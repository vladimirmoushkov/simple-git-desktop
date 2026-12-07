using System.Globalization;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Formatting;

namespace GitWorktreeClient.Workspace.Header;

/// <summary>What the sync button's commits card shows for a status (<see cref="SyncCardRules.KindOf"/>).</summary>
public enum SyncCardKind
{
    /// <summary>Nothing is open: no card.</summary>
    Hidden,
    /// <summary>No remote, detached HEAD, remotes being read, a bare repository, an operation in progress: one line.</summary>
    Message,
    /// <summary>Tracking an upstream with nothing on either side (the Fetch verb).</summary>
    UpToDate,
    /// <summary>Commits to push (the Push verb).</summary>
    Ahead,
    /// <summary>Commits to pull (the Pull verb with a count).</summary>
    Behind,
    /// <summary>Both: the Resolve verb, because a fast-forward pull cannot combine them.</summary>
    Diverged,
    /// <summary>A branch without an upstream (the Publish verb): its commits that no remote has.</summary>
    Publish
}

/// <summary>What the card reads when it opens; nothing is read for <see cref="SyncCardKind.Message"/>.</summary>
[Flags]
public enum SyncCardNeeds
{
    None = 0,
    /// <summary><c>@{upstream}..HEAD</c>: what a push sends.</summary>
    Outgoing = 1,
    /// <summary><c>HEAD..@{upstream}</c>: what a pull brings.</summary>
    Incoming = 2,
    /// <summary><c>HEAD --not --remotes</c>: what no remote has (a branch without an upstream).</summary>
    Unpublished = 4,
    /// <summary>The time of the last fetch, and whether the upstream still resolves.</summary>
    Fetch = 8
}

/// <summary>What one read of the card returned (any part may be missing when it was not needed).</summary>
public sealed record SyncCardData(GitCommitRange? Outgoing, GitCommitRange? Incoming, GitCommitRange? Unpublished,
    DateTimeOffset? FetchedAt, GitSyncTips? Tips)
{
    public static SyncCardData Empty { get; } = new(null, null, null, null, null);

    /// <summary>Holds every part <paramref name="needs"/> asks for.</summary>
    public bool Covers(SyncCardNeeds needs) =>
        (!needs.HasFlag(SyncCardNeeds.Outgoing) || Outgoing != null) &&
        (!needs.HasFlag(SyncCardNeeds.Incoming) || Incoming != null) &&
        (!needs.HasFlag(SyncCardNeeds.Unpublished) || Unpublished != null) &&
        (!needs.HasFlag(SyncCardNeeds.Fetch) || Tips != null);
}

public enum SyncCardRowKind
{
    /// <summary>A commit: subject at the left, "author · id · age" at the right.</summary>
    Commit,
    /// <summary>The caption row under the commits: "and 4 more".</summary>
    More,
    /// <summary>One muted line in place of the commits: "Reading commits…", or the read failed.</summary>
    Note,
    /// <summary>Space kept for a commit that is still being read, so the card does not change height when it arrives.</summary>
    Blank
}

/// <summary>One 28 px row of a card section.</summary>
public sealed record SyncCardRow(SyncCardRowKind Kind, string Text, string? Author = null, string? ShortId = null, string? Age = null)
{
    public bool IsCommit => Kind == SyncCardRowKind.Commit;
    public bool IsMore => Kind == SyncCardRowKind.More;
    public bool IsNote => Kind == SyncCardRowKind.Note;
    public bool HasAuthor => Author != null;

    /// <summary>"Mira Okafor · " before the short ID (rows of commits to pull).</summary>
    public string AuthorPart => Author is { } author ? $"{author} · " : "";

    /// <summary>" · 3 h" after the short ID.</summary>
    public string AgePart => Age is { } age ? $" · {age}" : "";

    public override string ToString() => Kind == SyncCardRowKind.Commit ? $"{Text}, {AuthorPart}{ShortId}{AgePart}" : Text;
}

/// <summary>
/// "To push" or "To pull": the arrow icon, the header ("2 commits to push to origin/feature/x") and the rows. The view
/// shows the header as <see cref="Lead"/> and the upstream's <see cref="Name"/>, which trims in the middle like every
/// branch name, so the header stays one line.
/// </summary>
public sealed record SyncCardSection(string Icon, string Header, IReadOnlyList<SyncCardRow> Rows, bool IsFirst, string? Name = null)
{
    /// <summary>A hairline above every section but the first.</summary>
    public bool HasSeparator => !IsFirst;

    /// <summary>The header before the upstream's name ("2 commits to push to"), or the whole header when it names none.</summary>
    public string Lead => Name != null && Header.EndsWith(" " + Name, StringComparison.Ordinal) ? Header[..^(Name.Length + 1)] : Header;

    public bool HasName => Name != null && Lead != Header;
}

/// <summary>
/// The card's content: sections of commits, or one line (and for up to date a muted detail under it), and a muted
/// footer (diverged: what to do).
/// </summary>
public sealed record SyncCardContent(SyncCardKind Kind, IReadOnlyList<SyncCardSection> Sections, string? Line, string? Detail,
    string? Footer)
{
    public static SyncCardContent Empty { get; } = new(SyncCardKind.Hidden, [], null, null, null);

    public bool HasSections => Sections.Count > 0;
    public bool HasLine => Line != null;
    public bool HasDetail => Detail != null;
    public bool HasFooter => Footer != null;
}

/// <summary>
/// The texts of the sync button's commits card and of its accessible summary, from the status and the sync verb
/// (<see cref="SyncRules"/>), as pure functions. The card and the button agree: its headers count the commits the
/// button counts (the status's ahead and behind), and a diverged branch is resolved in a terminal, as the Resolve verb
/// and the disabled Pull ("Git cannot fast-forward it") say.
/// </summary>
public static class SyncCardRules
{
    /// <summary>Commit rows per section; more show as "and N more".</summary>
    public const int RowLimit = GitRepository.SyncCommitLimit;

    public const string Reading = "Reading commits…";
    public const string ReadFailed = "The commits could not be read";
    public const string NotFetched = "Not fetched yet";

    /// <summary>
    /// The diverged footer. Not "Pull first": Pull fast-forwards only, so it is disabled for a diverged branch and the
    /// verb is Resolve (open a terminal).
    /// </summary>
    public const string DivergedAdvice = "Merge or rebase in a terminal, then push.";

    public static SyncCardKind KindOf(SyncVerb verb, RepositoryStatus? status) => status == null ? SyncCardKind.Hidden : verb switch
    {
        SyncVerb.None => SyncCardKind.Hidden,
        SyncVerb.Push => SyncCardKind.Ahead,
        SyncVerb.Pull => SyncCardKind.Behind,
        // Fetch on a branch that tracks an upstream: level with it at the last fetch (a bare repository, a detached HEAD
        // and an unborn branch have no upstream; without remotes the verb is Add remote…).
        SyncVerb.Fetch when status is { Branch: not null, Upstream: not null, Ahead: 0, Behind: 0, Operation: null } => SyncCardKind.UpToDate,
        SyncVerb.Resolve when status is { Operation: null, Ahead: > 0, Behind: > 0, Upstream: not null } => SyncCardKind.Diverged,
        SyncVerb.Publish => SyncCardKind.Publish,
        _ => SyncCardKind.Message
    };

    public static SyncCardNeeds NeedsOf(SyncCardKind kind) => kind switch
    {
        SyncCardKind.Ahead => SyncCardNeeds.Outgoing,
        SyncCardKind.Behind => SyncCardNeeds.Incoming,
        SyncCardKind.Diverged => SyncCardNeeds.Outgoing | SyncCardNeeds.Incoming,
        SyncCardKind.Publish => SyncCardNeeds.Unpublished,
        SyncCardKind.UpToDate => SyncCardNeeds.Fetch,
        _ => SyncCardNeeds.None
    };

    public static string Commits(int count) => count == 1 ? "1 commit" : $"{count.ToString("N0", CultureInfo.CurrentCulture)} commits";

    public static string ToPush(int count, string upstream) => $"{Commits(count)} to push to {upstream}";

    public static string ToPull(int count, string upstream) => $"{Commits(count)} on {upstream}";

    /// <summary>A branch without an upstream: "3 commits not on any remote" (before the read: "Commits not on any remote").</summary>
    public static string NotOnAnyRemote(int? count) => count switch
    {
        null => "Commits not on any remote",
        0 => "Every commit is on a remote",
        var value => $"{Commits(value.Value)} not on any remote"
    };

    public static string More(int count) => $"and {count.ToString("N0", CultureInfo.CurrentCulture)} more";

    public static string UpToDate(string upstream) => $"Up to date with {upstream}";

    /// <summary>The upstream is configured but its remote-tracking ref is gone (deleted on the remote and pruned).</summary>
    public static string Gone(string upstream) => $"{upstream} is gone";

    public static string Fetched(DateTimeOffset? at, DateTimeOffset now) => at is not { } time ? NotFetched
        : RelativeTimeFormatter.Short(now - time) is "just now" ? "Fetched just now"
        : $"Fetched {RelativeTimeFormatter.Short(now - time)} ago";

    /// <summary>
    /// The one line for <see cref="SyncCardKind.Message"/>, in the words of the button's tooltip: its first line (the
    /// action: "Add a remote to publish this repository", "Merge in progress. Continue in a terminal", "Reading
    /// remotes…"), except where that line is only the fallback Fetch and the state says more: "Detached HEAD", "Bare
    /// repository", and for a branch without commits the reason Push gives ("This branch has no commits yet").
    /// </summary>
    public static string Message(SyncVerb verb, RepositoryStatus status, string tooltip, bool isWorktree)
    {
        var lines = tooltip.Split('\n', 2);
        if (verb != SyncVerb.Fetch)
            return lines[0];
        if (!isWorktree)
            return "Bare repository";
        if (status.Branch == null)
            return "Detached HEAD";
        if (status.Head == null)
            return "This branch has no commits yet";
        return lines.Length > 1 ? lines[1] : lines[0];
    }

    /// <summary>
    /// The sync button's accessible help text: what the card says in one sentence. "2 commits to push to
    /// origin/feature/x", "3 commits to pull from origin/feature/x", "2 commits to push, 3 to pull from
    /// origin/feature/x", "Up to date with origin/main", and for the other states the card's line or the action.
    /// </summary>
    public static string Summary(SyncCardKind kind, SyncVerb verb, RepositoryStatus? status, string tooltip, bool isWorktree)
    {
        if (status == null || kind == SyncCardKind.Hidden)
            return "";
        var upstream = status.Upstream ?? "the upstream";
        return kind switch
        {
            SyncCardKind.Ahead => ToPush(status.Ahead, upstream),
            SyncCardKind.Behind => $"{Commits(status.Behind)} to pull from {upstream}",
            SyncCardKind.Diverged =>
                $"{Commits(status.Ahead)} to push, {status.Behind.ToString("N0", CultureInfo.CurrentCulture)} to pull from {upstream}",
            SyncCardKind.UpToDate => UpToDate(upstream),
            SyncCardKind.Publish => tooltip.Split('\n', 2)[0],
            _ => Message(verb, status, tooltip, isWorktree)
        };
    }

    /// <summary>
    /// The card for <paramref name="state"/> and <paramref name="status"/>. <paramref name="data"/> is the read for this
    /// state (null while nothing usable has arrived: the rows keep their space blank, and after the reading delay the
    /// first says "Reading commits…" when <paramref name="showReading"/>); <paramref name="failed"/> shows one muted line
    /// instead of the rows.
    /// </summary>
    public static SyncCardContent Build(SyncState state, RepositoryStatus? status, bool isWorktree, SyncCardData? data,
        bool showReading, bool failed, DateTimeOffset now)
    {
        var kind = state.Card;
        if (status == null || kind == SyncCardKind.Hidden)
            return SyncCardContent.Empty;
        var upstream = status.Upstream ?? "the upstream";
        switch (kind)
        {
            case SyncCardKind.Message:
                return new SyncCardContent(kind, [], Message(state.Verb, status, state.Tooltip, isWorktree), null, null);
            case SyncCardKind.UpToDate:
            {
                var gone = data?.Tips is { Upstream: null };
                var detail = data?.Tips == null ? (failed ? ReadFailed : "") : Fetched(data.FetchedAt, now);
                return new SyncCardContent(kind, [], gone ? Gone(upstream) : UpToDate(upstream), detail, null);
            }
        }

        // Diverged: what a pull brings first, then what a push sends (the order the user resolves them in).
        var sections = new List<SyncCardSection>(2);
        if (kind is SyncCardKind.Behind or SyncCardKind.Diverged)
            sections.Add(Section("IconArrowDown", ToPull(status.Behind, upstream), status.Behind, failed ? null : data?.Incoming,
                withAuthor: true, showReading, failed, now, sections.Count == 0) with { Name = upstream });
        if (kind is SyncCardKind.Ahead or SyncCardKind.Diverged)
            sections.Add(Section("IconArrowUp", ToPush(status.Ahead, upstream), status.Ahead, failed ? null : data?.Outgoing,
                withAuthor: false, showReading, failed, now, sections.Count == 0) with { Name = upstream });
        if (kind == SyncCardKind.Publish)
        {
            // The button shows no count without an upstream: the header counts what the read found.
            var range = failed ? null : data?.Unpublished;
            sections.Add(Section("IconArrowUp", NotOnAnyRemote(range?.Count), range?.Count ?? 1, range, withAuthor: false,
                showReading, failed, now, isFirst: true));
        }
        return new SyncCardContent(kind, sections, null, null, kind == SyncCardKind.Diverged ? DivergedAdvice : null);
    }

    /// <summary>
    /// One section: the header counts <paramref name="count"/> (the button's count); up to <see cref="RowLimit"/> commit
    /// rows and "and N more" for the rest. Until <paramref name="range"/> arrives the rows stay blank at their final
    /// height, and the first section's first row reads "Reading commits…" once <paramref name="showReading"/>; a failed
    /// read shows one muted line in the first section instead of rows.
    /// </summary>
    private static SyncCardSection Section(string icon, string header, int count, GitCommitRange? range, bool withAuthor,
        bool showReading, bool failed, DateTimeOffset now, bool isFirst)
    {
        var rows = new List<SyncCardRow>(RowLimit + 1);
        if (failed)
        {
            if (isFirst)
                rows.Add(new SyncCardRow(SyncCardRowKind.Note, ReadFailed));
            return new SyncCardSection(icon, header, rows, isFirst);
        }
        if (range != null)
        {
            foreach (var commit in range.Commits.Take(RowLimit))
                rows.Add(Row(commit, withAuthor, now));
            if (count > rows.Count)
                rows.Add(new SyncCardRow(SyncCardRowKind.More, More(count - rows.Count)));
            return new SyncCardSection(icon, header, rows, isFirst);
        }
        var reserved = Math.Min(Math.Max(count, 1), RowLimit);
        for (var index = 0; index < reserved; index++)
            rows.Add(index == 0 && isFirst && showReading
                ? new SyncCardRow(SyncCardRowKind.Note, Reading)
                : new SyncCardRow(SyncCardRowKind.Blank, ""));
        if (count > RowLimit)
            rows.Add(new SyncCardRow(SyncCardRowKind.More, ""));
        return new SyncCardSection(icon, header, rows, isFirst);
    }

    /// <summary>"Subject" with "a1b2c3d · 3 h", or "Mira Okafor · a1b2c3d · 2 h" for commits to pull.</summary>
    public static SyncCardRow Row(Commit commit, bool withAuthor, DateTimeOffset now)
    {
        var age = DateTimeOffset.TryParse(commit.Date, CultureInfo.InvariantCulture, DateTimeStyles.None, out var date)
            ? RelativeTimeFormatter.Short(now - date) : null;
        return new SyncCardRow(SyncCardRowKind.Commit, commit.Subject.Length > 0 ? commit.Subject : "(no message)",
            withAuthor ? commit.Author : null, commit.Id[..Math.Min(7, commit.Id.Length)], age);
    }
}
