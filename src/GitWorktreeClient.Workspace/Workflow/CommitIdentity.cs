using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Settings;

namespace GitWorktreeClient.Workspace.Workflow;

/// <summary>
/// The composer's view of the commit identity. The rules and their storage are the settings feature's
/// (<see cref="CommitIdentities"/>: choice per repository, App default that follows the default, R32's inheritance);
/// this adds what the chip and the commit need: whether it is usable, the text, and the override for Core.
/// </summary>
public sealed record ComposerIdentity(GitIdentity? Identity, string Source, GitIdentity? Override)
{
    public static readonly ComposerIdentity Reading = new(null, "Reading the commit identity…", null);

    public bool IsUsable => Identity is { IsComplete: true };
    public string Display => IsUsable ? CommitIdentities.Caption(Identity!) : "No commit identity";

    /// <summary>
    /// Resolves with the settings feature's rules. <paramref name="configured"/> is Git's author for the checkout
    /// (empty when it could not be read).
    /// </summary>
    public static ComposerIdentity Resolve(AppSettings settings, string commonDirectory, ConfiguredGitAuthor configured)
    {
        var resolved = CommitIdentities.Resolve(settings, commonDirectory, configured);
        return new ComposerIdentity(resolved.Identity, resolved.Source, CommitIdentities.CommitOverride(settings, commonDirectory, configured));
    }

    /// <summary>What <paramref name="choice"/> would give, without storing it (the picker's detail lines).</summary>
    public static ComposerIdentity Preview(AppSettings settings, string commonDirectory, ConfiguredGitAuthor configured,
        RepositoryIdentityChoice choice)
    {
        var probe = settings.Clone();
        CommitIdentities.SetChoice(probe, commonDirectory, choice);
        return Resolve(probe, commonDirectory, configured);
    }
}

/// <summary>Presentation helpers for identities.</summary>
public static class CommitIdentity
{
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

    /// <summary>Saved profiles that are complete, without duplicates (detected identities are never added: inconsistency 15).</summary>
    public static IReadOnlyList<GitIdentity> Profiles(AppSettings settings) =>
        settings.AuthorProfiles.Where(profile => profile is { IsComplete: true })
            .DistinctBy(profile => (profile.Name.Trim(), profile.Email.Trim().ToLowerInvariant())).ToArray();
}
