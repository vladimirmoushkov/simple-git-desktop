using System.Collections.ObjectModel;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Threading;

namespace GitWorktreeClient.Workspace.Settings;

/// <summary>A profile row: its current value and the saved profile it started from (null for one added now).</summary>
public sealed class IdentityEntry(GitIdentity? original, GitIdentity identity) : ObservableObject
{
    private GitIdentity _identity = identity;

    public GitIdentity? Original { get; } = original;

    public GitIdentity Identity
    {
        get => _identity;
        internal set
        {
            if (Set(ref _identity, value))
            {
                Raise(nameof(Caption));
                Raise(nameof(Name));
                Raise(nameof(Email));
            }
        }
    }

    public string Name => _identity.Name;
    public string Email => _identity.Email;
    public string Caption => CommitIdentities.Caption(_identity);

    /// <summary>Automation peers fall back to the item's text; never the type name.</summary>
    public override string ToString() => Caption;
}

/// <summary>
/// The commit identity profiles being edited (R32's identities window): add, edit, remove, plus detected identities
/// offered with an explicit Add. Nothing is written until <see cref="ApplyTo"/>; the owner decides when (the
/// identities dialog's own Save, or the parent dialog's Save — inconsistency 15).
/// </summary>
public sealed class IdentityEditor : ObservableObject
{
    private readonly HashSet<GitIdentity> _originals;
    private IdentityEntry? _selected;

    public IdentityEditor(IReadOnlyList<GitIdentity> profiles, IReadOnlyList<DetectedIdentity>? detected = null)
        : this(profiles.Where(profile => profile.IsComplete).Distinct().Select(profile => new IdentityEntry(profile, profile)),
            profiles.Where(profile => profile.IsComplete), detected ?? [])
    {
    }

    private IdentityEditor(IEnumerable<IdentityEntry> entries, IEnumerable<GitIdentity> originals, IReadOnlyList<DetectedIdentity> detected)
    {
        Entries = new ObservableCollection<IdentityEntry>(entries);
        _originals = [.. originals];
        Suggestions = new ObservableCollection<DetectedIdentity>(
            detected.Where(item => item.Identity.IsComplete && Entries.All(entry => entry.Identity != item.Identity)));
        _selected = Entries.FirstOrDefault();
        Entries.CollectionChanged += (_, _) => Raise(nameof(IsEmpty));
        Suggestions.CollectionChanged += (_, _) => Raise(nameof(HasSuggestions));
    }

    public bool HasSuggestions => Suggestions.Count > 0;

    public ObservableCollection<IdentityEntry> Entries { get; }

    /// <summary>Detected identities that are not profiles yet.</summary>
    public ObservableCollection<DetectedIdentity> Suggestions { get; }

    public bool IsEmpty => Entries.Count == 0;

    public IdentityEntry? Selected
    {
        get => _selected;
        set { if (Set(ref _selected, value)) Raise(nameof(HasSelection)); }
    }

    public bool HasSelection => _selected != null;

    /// <summary>Something differs from the saved profiles.</summary>
    public bool IsDirty { get; private set; }

    public IReadOnlyList<GitIdentity> Profiles => Entries.Select(entry => entry.Identity).ToArray();

    /// <summary>"Enter a name and email." / "This identity already exists." / null when the edit is allowed.</summary>
    public string? Check(GitIdentity candidate, IdentityEntry? editing)
    {
        if (!candidate.IsComplete)
            return "Enter a name and email.";
        if (Entries.Any(entry => !ReferenceEquals(entry, editing) && entry.Identity == candidate))
            return "This identity already exists.";
        return null;
    }

    public IdentityEntry Add(GitIdentity identity)
    {
        Require(identity, null);
        var entry = new IdentityEntry(null, Trim(identity));
        Entries.Add(entry);
        RemoveSuggestion(entry.Identity);
        Selected = entry;
        MarkDirty();
        return entry;
    }

    public void Replace(IdentityEntry entry, GitIdentity identity)
    {
        Require(identity, entry);
        entry.Identity = Trim(identity);
        RemoveSuggestion(entry.Identity);
        MarkDirty();
    }

    public void Remove(IdentityEntry entry)
    {
        var index = Entries.IndexOf(entry);
        if (index < 0)
            return;
        Entries.RemoveAt(index);
        Selected = Entries.Count == 0 ? null : Entries[Math.Min(index, Entries.Count - 1)];
        MarkDirty();
    }

    /// <summary>Offers a detected identity (when it is neither a profile nor already offered).</summary>
    public void Offer(DetectedIdentity suggestion)
    {
        if (suggestion.Identity.IsComplete && Entries.All(entry => entry.Identity != suggestion.Identity) &&
            Suggestions.All(item => item.Identity != suggestion.Identity))
            Suggestions.Insert(0, suggestion);
    }

    public void AddSuggestion(DetectedIdentity suggestion)
    {
        if (Check(suggestion.Identity, null) == null)
            Add(suggestion.Identity);
        RemoveSuggestion(suggestion.Identity);
    }

    /// <summary>
    /// What a saved identity became: its edited value, null when its profile was removed, or itself when it was never a
    /// profile (R32's <c>UpdatedIdentity</c>, extended to identities outside the profile list).
    /// </summary>
    public GitIdentity? Updated(GitIdentity? identity)
    {
        if (identity == null)
            return null;
        if (Entries.FirstOrDefault(entry => entry.Original == identity) is { } entry)
            return entry.Identity;
        return _originals.Contains(identity) ? null : identity;
    }

    /// <summary>A copy to edit again (the original mapping is kept, so edits chain back to the saved profiles).</summary>
    public IdentityEditor Clone(IReadOnlyList<DetectedIdentity>? detected = null)
    {
        var copy = new IdentityEditor(Entries.Select(entry => new IdentityEntry(entry.Original, entry.Identity)), _originals,
            detected ?? Suggestions.ToArray());
        if (IsDirty)
            copy.MarkDirty();
        return copy;
    }

    /// <summary>
    /// Replaces the saved profiles and remaps everything that referred to one: the default identity and every
    /// repository identity (a removed profile returns those to Automatic).
    /// </summary>
    public void ApplyTo(AppSettings settings)
    {
        settings.AuthorProfiles = Profiles.ToList();
        if (CommitIdentities.Default(settings) is { } fallback)
            CommitIdentities.SetDefault(settings, Updated(fallback));
        foreach (var (directory, identity) in settings.AuthorByRepository.ToArray())
        {
            if (Updated(identity) is { } updated)
                settings.AuthorByRepository[directory] = updated;
            else
                settings.AuthorByRepository.Remove(directory);
        }
    }

    private void Require(GitIdentity identity, IdentityEntry? editing)
    {
        if (Check(Trim(identity), editing) is { } problem)
            throw new ArgumentException(problem);
    }

    private static GitIdentity Trim(GitIdentity identity) => new(identity.Name.Trim(), identity.Email.Trim());

    private void RemoveSuggestion(GitIdentity identity)
    {
        foreach (var suggestion in Suggestions.Where(item => item.Identity == identity).ToArray())
            Suggestions.Remove(suggestion);
    }

    private void MarkDirty()
    {
        if (IsDirty)
            return;
        IsDirty = true;
        Raise(nameof(IsDirty));
    }
}
