using GitWorktreeClient.Core;

namespace GitWorktreeClient.Workspace.Header;

/// <summary>What the primary segment of the sync button does.</summary>
public enum SyncVerb
{
    /// <summary>Nothing is open: the sync button is hidden.</summary>
    None,
    /// <summary>The remotes of a newly opened repository are still being read: neutral and disabled, never a wrong verb.</summary>
    Pending,
    Fetch,
    Pull,
    Push,
    Publish,
    /// <summary>An operation is in progress or the branch has diverged: open a terminal.</summary>
    Resolve,
    /// <summary>No remote: "Add remote…".</summary>
    Configure
}

/// <summary>
/// The sync button and menu for one status: verb, counts, tooltips and which menu items apply (and why not), what its
/// commits card shows (<see cref="Card"/>) and the button's accessible summary of it (<see cref="Summary"/>).
/// </summary>
public sealed record SyncState(
    SyncVerb Verb,
    string Label,
    string Icon,
    string Counts,
    string Tooltip,
    string? FetchBlocked,
    string? PullBlocked,
    string? PushBlocked,
    string? RewriteBlocked,
    bool PushPublishes,
    string FetchDescription = SyncRules.FetchDefault,
    SyncCardKind Card = SyncCardKind.Hidden,
    string Summary = "",
    bool IsWorktree = true)
{
    public bool CanFetch => FetchBlocked == null;
    public bool CanPull => PullBlocked == null;
    public bool CanPush => PushBlocked == null;
    public bool CanRewrite => RewriteBlocked == null;
    public bool IsVisible => Verb != SyncVerb.None;
    public bool IsActionable => Verb is not (SyncVerb.None or SyncVerb.Pending);

    public static SyncState Hidden { get; } = new(SyncVerb.None, "", "IconFetch", "", "", "Open a repository first",
        "Open a repository first", "Open a repository first", "Open a repository first", false);
}

/// <summary>
/// R32's sync rules (PARITY §4, <c>MainWindow.Interactions.cs:171-229</c>) as one pure function, with four corrections:
/// <list type="bullet">
/// <item>Inconsistency 1: "Rewrite remote branch…" uses the handler's rule (behind 1–5, ahead 0–5) instead of also
/// requiring "no resolution needed", which hid it for every diverged branch.</item>
/// <item>Inconsistency 11: while the remotes of a newly opened repository are unknown the verb is
/// <see cref="SyncVerb.Pending"/> rather than a brief "Add remote…".</item>
/// <item>Inconsistency 21: with no remote, Push/Publish points to "Add remote…" rather than to a terminal.</item>
/// <item>Correction 4: a branch level with its upstream shows Fetch, not Pull ("Fetch &amp; pull" in R32), next to a
/// commits card that says it is up to date; Pull stays in the menu.</item>
/// </list>
/// The menu always lists Fetch, Pull, Push and Rewrite; an item that does not apply is disabled with the reason.
/// </summary>
public static class SyncRules
{
    public const string ReadingRemotes = "Reading remotes…";

    /// <summary>The Fetch description before the remotes are known.</summary>
    public const string FetchDefault = "Fetch from the branch's remote";

    /// <summary>
    /// The remote a plain <c>git fetch</c> contacts for this checkout, by Git's own rule (Core's fetch uses the same):
    /// the current branch's remote (read from its upstream, the longest remote name it starts with), else the only
    /// remote, else <c>origin</c> when there is one. Null when none of these applies.
    /// </summary>
    public static string? FetchRemote(RepositoryStatus status, IReadOnlyList<string> remotes)
    {
        if (status is { Branch: not null, Upstream: { } upstream } &&
            remotes.Where(remote => upstream.StartsWith(remote + "/", StringComparison.Ordinal)).MaxBy(remote => remote.Length) is { } tracked)
            return tracked;
        return remotes.Count == 1 ? remotes[0] : remotes.Contains("origin", StringComparer.Ordinal) ? "origin" : null;
    }

    /// <param name="status">The open checkout's status, or null when nothing is open.</param>
    /// <param name="isWorktree">The checkout has a working tree (not a bare repository).</param>
    /// <param name="remotes">The repository's remotes, or null while they are being read.</param>
    public static SyncState Compute(RepositoryStatus? status, bool isWorktree, IReadOnlyList<string>? remotes)
    {
        if (status == null)
            return SyncState.Hidden;

        var known = remotes != null;
        var hasRemote = remotes is { Count: > 0 };
        var canPull = hasRemote && isWorktree && status is { Upstream: not null, Operation: null };
        var canPush = canPull && status is { Ahead: > 0, Behind: 0 };
        var diverged = status is { Ahead: > 0, Behind: > 0 };
        var requiresResolution = isWorktree && (status.Operation != null || diverged);

        // Pull only when the upstream has commits this branch lacks; a branch level with its upstream (at the last fetch)
        // offers Fetch, which is what can bring something new (correction 4).
        var verb = requiresResolution ? SyncVerb.Resolve
            : !known ? SyncVerb.Pending
            : !hasRemote ? SyncVerb.Configure
            : canPush ? SyncVerb.Push
            : canPull && status.Behind > 0 ? SyncVerb.Pull
            : isWorktree && status is { Branch: not null, Head: not null, Upstream: null } ? SyncVerb.Publish
            : SyncVerb.Fetch;

        var counts = status switch
        {
            { Operation: not null } => "",
            { Ahead: > 0, Behind: > 0 } => $"↑{status.Ahead:N0} ↓{status.Behind:N0}",
            { Ahead: > 0 } => $"↑{status.Ahead:N0}",
            { Behind: > 0 } => $"↓{status.Behind:N0}",
            _ => ""
        };

        // One fetch from the remote Git contacts for this branch (R32 ran the same "git fetch"): the text names it.
        var fetchDescription = remotes is { Count: > 0 } && FetchRemote(status, remotes) is { } fetchRemote
            ? $"Fetch from {fetchRemote}" : FetchDefault;
        var (label, icon, action) = verb switch
        {
            SyncVerb.Pending => ("Sync", "IconFetch", ReadingRemotes),
            SyncVerb.Fetch => ("Fetch", "IconFetch", fetchDescription),
            SyncVerb.Pull => ("Pull", "IconPull", "Fetch and fast-forward this branch"),
            SyncVerb.Push => ("Push", "IconPush", $"Push {Plural(status.Ahead, "commit")} to {status.Upstream}"),
            SyncVerb.Publish => ("Publish", "IconPublish", $"Publish {status.Branch} to a remote and track it"),
            SyncVerb.Resolve => ("Resolve", "IconTerminal", status.Operation != null
                ? $"{status.Operation}. Continue in a terminal"
                : $"This branch and {status.Upstream} have diverged. Resolve it in a terminal"),
            SyncVerb.Configure => ("Add remote…", "IconGlobe", "Add a remote to publish this repository"),
            _ => ("", "IconFetch", "")
        };

        var tooltip = StateLine(status, isWorktree, hasRemote, known) is { Length: > 0 } line ? $"{action}\n{line}" : action;

        string? fetchBlocked = !known ? ReadingRemotes : !hasRemote ? "Add a remote first" : null;

        string? pullBlocked = !known ? ReadingRemotes
            : !isWorktree ? "A bare repository has no branch to pull into"
            : !hasRemote ? "Add a remote first"
            : status.Branch == null ? "Switch to a branch to pull"
            : status.Upstream == null ? "This branch has no upstream. Publish it first"
            : status.Operation != null ? $"{status.Operation}. Finish it first"
            : diverged ? $"This branch and {status.Upstream} have diverged, so Git cannot fast-forward it"
            : null;

        var publishes = status.Upstream == null;
        string? pushBlocked = !known ? ReadingRemotes
            : !isWorktree ? "A bare repository has no branch to push"
            : !hasRemote ? "Add a remote first"
            : status.Branch == null ? "Switch to a branch to push"
            : status.Head == null ? "This branch has no commits yet"
            : status.Operation != null ? $"{status.Operation}. Finish it first"
            : publishes ? null
            : status.Behind > 0 ? $"{status.Upstream} has commits this branch does not have. Pull first"
            : status.Ahead == 0 ? $"Nothing to push: this branch matches {status.Upstream} at last fetch"
            : null;

        var card = SyncCardRules.KindOf(verb, status);
        return new SyncState(verb, label, icon, counts, tooltip, fetchBlocked, pullBlocked, pushBlocked,
            RewriteBlockedReason(status, isWorktree, hasRemote, known), publishes, fetchDescription, card,
            SyncCardRules.Summary(card, verb, status, tooltip, isWorktree), isWorktree);
    }

    /// <summary>
    /// "Rewrite remote branch…" applies to a checkout on a branch with a HEAD, tracking a remote branch, with no
    /// operation in progress, behind its upstream by 1–5 commits and ahead by at most 5 (Core's
    /// <see cref="GitRepository.IsSmallRemoteRewrite"/>). Null when it applies.
    /// </summary>
    public static string? RewriteBlockedReason(RepositoryStatus status, bool isWorktree, bool hasRemote, bool remotesKnown = true)
    {
        if (!remotesKnown)
            return ReadingRemotes;
        if (!isWorktree || !hasRemote || status is not { Branch: not null, Head: not null, Upstream: not null })
            return "Available on a branch that tracks a remote branch";
        if (status.Operation != null)
            return $"{status.Operation}. Finish it first";
        if (status.Behind == 0)
            return $"The remote branch has nothing this branch lacks: push instead";
        if (!GitRepository.IsSmallRemoteRewrite(status.Ahead, status.Behind))
            return $"Available when the branches differ by at most {GitRepository.MaximumRewriteDivergence} commits on each side";
        return null;
    }

    public static bool CanRewrite(RepositoryStatus status, bool isWorktree, bool hasRemote) =>
        RewriteBlockedReason(status, isWorktree, hasRemote) == null;

    /// <summary>The second tooltip line: where the branch stands (R32's counts text and tooltip).</summary>
    private static string StateLine(RepositoryStatus status, bool isWorktree, bool hasRemote, bool known) => status switch
    {
        { Operation: not null } => "Operation in progress",
        { Upstream: { } upstream } => $"{status.Ahead:N0} ahead · {status.Behind:N0} behind {upstream} at last fetch",
        { Branch: not null } => !known ? "" : hasRemote ? "No upstream" : "Local only",
        _ => isWorktree ? "Detached HEAD" : "Bare repository"
    };

    private static string Plural(int count, string noun) => count == 1 ? $"1 {noun}" : $"{count:N0} {noun}s";
}
