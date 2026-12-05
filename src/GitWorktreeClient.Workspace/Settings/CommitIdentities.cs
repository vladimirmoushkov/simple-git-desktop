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

/// <summary>
/// The identity a commit will use (null when there is none) and where it comes from (the composer's tooltip).
/// <see cref="Override"/> is what the commit passes to Git: null when Git's own configuration already gives exactly
/// <see cref="Identity"/>.
/// </summary>
public sealed record ResolvedIdentity(GitIdentity? Identity, string Source, GitIdentity? Override = null)
{
    private static readonly GitIdentity None = new("", "");

    public bool IsUsable => Identity is { IsComplete: true };

    /// <summary>The identity, or an empty one.</summary>
    public GitIdentity Effective => Identity ?? None;

    public string Display => IsUsable ? CommitIdentities.Caption(Effective) : "No commit identity";
}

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
/// <item>Automatic: Git decides, field by field, with its own precedence (command line, worktree, repository, global,
/// system); the app default fills a field Git does not set. (R32 let the app default beat the global and system
/// values; the integrated app keeps the composer's rule, see <see cref="GitValueWins"/>.)</item>
/// </list>
/// The composer, Settings and Repository settings all read and write the choice through this class.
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
    public static ResolvedIdentity Resolve(AppSettings settings, string commonDirectory, ConfiguredGitAuthor? configured) =>
        Resolve(ChoiceFor(settings, commonDirectory), configured, Default(settings));

    /// <summary>
    /// Resolves the effective identity of <paramref name="choice"/>. <paramref name="git"/> is Git's configured author
    /// for the checkout (null when unknown); <paramref name="appDefault"/> the complete app default or null.
    /// </summary>
    public static ResolvedIdentity Resolve(RepositoryIdentityChoice choice, ConfiguredGitAuthor? git, GitIdentity? appDefault)
    {
        var configured = git?.Identity ?? new GitIdentity("", "");
        switch (choice.Mode)
        {
            case RepositoryIdentityMode.Profile when choice.Profile is { IsComplete: true } chosen:
                return new ResolvedIdentity(chosen, "Saved for this repository", Same(chosen, configured) ? null : chosen);
            case RepositoryIdentityMode.AppDefault when appDefault is { IsComplete: true } fallback:
                return new ResolvedIdentity(fallback, "App default", Same(fallback, configured) ? null : fallback);
        }

        // Automatic (or App default without a complete default): per field, Git's value where it wins, else the app default.
        var nameFromGit = GitValueWins(git?.NameScope, configured.Name);
        var emailFromGit = GitValueWins(git?.EmailScope, configured.Email);
        var effective = new GitIdentity(nameFromGit ? configured.Name : appDefault?.Name ?? "",
            emailFromGit ? configured.Email : appDefault?.Email ?? "");
        string source;
        if (nameFromGit && emailFromGit)
            source = git!.NameScope == git.EmailScope || git.NameScope == null
                ? GitSource(git.EmailScope)
                : $"{GitSource(git.NameScope)} and {GitSource(git.EmailScope).Replace("Git ", "", StringComparison.Ordinal)}";
        else if (!nameFromGit && !emailFromGit)
            source = effective.IsComplete ? "Inherited app default" : "No identity is configured";
        else
            source = effective.IsComplete ? "Git configuration, completed by the app default" : "Git configuration is incomplete";
        if (choice.Mode == RepositoryIdentityMode.AppDefault)
            source = $"App default is not set · {source}";
        return effective.IsComplete
            ? new ResolvedIdentity(effective, source, Same(effective, configured) ? null : effective)
            : new ResolvedIdentity(null, source);
    }

    /// <summary>
    /// Whether Git's value for a field is used under Automatic. Any non-empty value Git reports wins (its own
    /// precedence already picked command line, worktree, repository, global or system), so the app default only fills
    /// what Git leaves unset. R32 instead let the app default beat global and system values
    /// (<c>scope is "local" or "worktree" or "command"</c> here).
    /// </summary>
    private static bool GitValueWins(string? scope, string value) => !string.IsNullOrWhiteSpace(value);

    /// <summary>
    /// The identity to pass to <c>GitRepository.CommitAsync</c>: null when Git's own configuration already gives the
    /// result (R32's <c>GetCommitOverrideAsync</c>).
    /// </summary>
    public static GitIdentity? CommitOverride(AppSettings settings, string commonDirectory, ConfiguredGitAuthor configured) =>
        Resolve(settings, commonDirectory, configured).Override;

    public static string GitSource(string? scope) => scope switch
    {
        "worktree" => "Git worktree configuration",
        "local" => "Git repository configuration",
        "global" => "Git global configuration",
        "system" => "Git system configuration",
        "command" => "Git command-line configuration",
        _ => "Git configuration"
    };

    /// <summary>Avatar initials from the first and last name parts (grapheme-safe); "·" without a name.</summary>
    public static string Initials(string? name)
    {
        var parts = (name ?? "").Split(' ', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
        if (parts.Length == 0)
            return "·";
        static string First(string part) =>
            System.Globalization.StringInfo.GetNextTextElementLength(part) is var length and > 0 ? part[..length].ToUpperInvariant() : "";
        return parts.Length == 1 ? First(parts[0]) : First(parts[0]) + First(parts[^1]);
    }

    /// <summary>Saved profiles that are complete, without duplicates (auto-detected identities are never added: inconsistency 15).</summary>
    public static IReadOnlyList<GitIdentity> Profiles(AppSettings settings) =>
        settings.AuthorProfiles.Where(profile => profile is { IsComplete: true })
            .DistinctBy(profile => (profile.Name.Trim(), profile.Email.Trim().ToLowerInvariant())).ToArray();

    private static bool Same(GitIdentity left, GitIdentity right) =>
        string.Equals(left.Name.Trim(), right.Name.Trim(), StringComparison.Ordinal) &&
        string.Equals(left.Email.Trim(), right.Email.Trim(), StringComparison.OrdinalIgnoreCase);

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
