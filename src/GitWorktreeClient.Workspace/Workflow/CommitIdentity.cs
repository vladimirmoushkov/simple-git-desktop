using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Settings;

namespace GitWorktreeClient.Workspace.Workflow;

/// <summary>How a repository picks its commit identity.</summary>
public enum IdentityMode
{
    /// <summary>Git decides (worktree, then repository, then global configuration); the app default fills a missing field.</summary>
    Automatic,
    /// <summary>The app default identity, following later changes to it (inconsistency 16: never a pinned copy).</summary>
    AppDefault,
    /// <summary>One identity saved for this repository.</summary>
    Explicit
}

/// <summary>The stored choice for one repository.</summary>
public sealed record IdentityChoice(IdentityMode Mode, GitIdentity? Identity = null)
{
    public static readonly IdentityChoice Automatic = new(IdentityMode.Automatic);
    public static readonly IdentityChoice AppDefault = new(IdentityMode.AppDefault);
}

/// <summary>
/// The identity the next commit uses. <see cref="Override"/> is what the commit passes to Git (null: Git's own
/// configuration already gives exactly <see cref="Effective"/>).
/// </summary>
public sealed record ResolvedIdentity(GitIdentity Effective, string Source, GitIdentity? Override)
{
    public bool IsUsable => Effective.IsComplete;
    public string Display => IsUsable ? $"{Effective.Name} <{Effective.Email}>" : "No commit identity";
}

/// <summary>
/// Commit identity rules. Pure functions over the stored choice, Git's configured author (with scopes) and the app
/// default, plus reading and writing the per-repository choice in <see cref="AppSettings"/>.
/// <para>
/// Storage stays R32-compatible: an explicit identity is <c>AuthorByRepository[commonDir]</c>; "App default" is
/// <c>AuthorFollowsDefault</c> (a list of common directories), so a later default change in Settings applies.
/// </para>
/// </summary>
public static class CommitIdentity
{
    public static IdentityChoice ChoiceFor(AppSettings settings, string commonDirectory)
    {
        var key = PathKeys.Normalize(commonDirectory);
        if (settings.AuthorByRepository.TryGetValue(key, out var identity) && identity is { IsComplete: true })
            return new IdentityChoice(IdentityMode.Explicit, identity);
        return settings.AuthorFollowsDefault.Any(entry => PathKeys.Same(entry, key)) ? IdentityChoice.AppDefault : IdentityChoice.Automatic;
    }

    /// <summary>Stores the choice (UI thread; the store writes off the UI thread).</summary>
    public static void Store(SettingsStore store, string commonDirectory, IdentityChoice choice)
    {
        var key = PathKeys.Normalize(commonDirectory);
        store.Update(settings =>
        {
            settings.AuthorFollowsDefault.RemoveAll(entry => PathKeys.Same(entry, key));
            settings.AuthorByRepository.Remove(key);
            switch (choice.Mode)
            {
                case IdentityMode.Explicit when choice.Identity is { IsComplete: true } identity:
                    settings.AuthorByRepository[key] = identity;
                    break;
                case IdentityMode.AppDefault:
                    settings.AuthorFollowsDefault.Add(key);
                    break;
            }
        });
    }

    public static GitIdentity? AppDefaultOf(AppSettings settings) =>
        new GitIdentity(settings.DefaultAuthorName ?? "", settings.DefaultAuthorEmail ?? "") is { IsComplete: true } identity ? identity : null;

    /// <summary>
    /// Resolves the effective identity. <paramref name="git"/> is Git's configured author for the checkout (null when it
    /// could not be read); <paramref name="appDefault"/> the complete app default or null.
    /// </summary>
    public static ResolvedIdentity Resolve(IdentityChoice choice, ConfiguredGitAuthor? git, GitIdentity? appDefault)
    {
        var configured = git?.Identity ?? new GitIdentity("", "");
        switch (choice.Mode)
        {
            case IdentityMode.Explicit when choice.Identity is { IsComplete: true } chosen:
                return new ResolvedIdentity(chosen, "Chosen for this repository", Same(chosen, configured) ? null : chosen);
            case IdentityMode.AppDefault when appDefault is { IsComplete: true } fallback:
                return new ResolvedIdentity(fallback, "App default", Same(fallback, configured) ? null : fallback);
        }

        // Automatic (or App default without a complete default): Git's value per field, the app default where Git has none.
        var nameFromGit = !string.IsNullOrWhiteSpace(configured.Name);
        var emailFromGit = !string.IsNullOrWhiteSpace(configured.Email);
        var effective = new GitIdentity(nameFromGit ? configured.Name : appDefault?.Name ?? "",
            emailFromGit ? configured.Email : appDefault?.Email ?? "");
        string source;
        if (nameFromGit && emailFromGit)
            source = git!.NameScope == git.EmailScope || git.NameScope == null
                ? ScopeText(git.EmailScope)
                : $"{ScopeText(git.NameScope)} and {ScopeText(git.EmailScope).Replace("Git ", "", StringComparison.Ordinal)}";
        else if (!nameFromGit && !emailFromGit)
            source = effective.IsComplete ? "App default (Git has no identity)" : "Git has no identity and there is no app default";
        else
            source = effective.IsComplete ? "Git configuration, completed by the app default" : "Git configuration is incomplete";
        if (choice.Mode == IdentityMode.AppDefault)
            source = $"App default is not set · {source}";
        return new ResolvedIdentity(effective, source, effective.IsComplete && !Same(effective, configured) ? effective : null);
    }

    public static string ScopeText(string? scope) => scope switch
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
}
