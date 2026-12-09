using SimpleGit.Core;
using SimpleGit.Workspace.Commands;
using SimpleGit.Workspace.Formatting;
using SimpleGit.Workspace.Header;
using SimpleGit.Workspace.Shell;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Workspace.Tests;

/// <summary>The commits card's texts for every state, singular and plural, and their agreement with the sync button.</summary>
public sealed class SyncCardRulesTests
{
    private static readonly string[] Origin = ["origin"];
    private static readonly DateTimeOffset Now = new(2026, 12, 7, 12, 0, 0, TimeSpan.Zero);

    private static RepositoryStatus Status(int ahead = 0, int behind = 0, string? upstream = "origin/feature/x", string? branch = "feature/x",
        string? head = "0123456789012345678901234567890123456789", string? operation = null) =>
        new(head, branch, upstream, ahead, behind, [], operation);

    private static Commit Commit(int index, string author = "Alex Morgan", TimeSpan? age = null) =>
        new($"a1b2c3d{index}".PadRight(40, '0'), [], author, (Now - (age ?? TimeSpan.FromHours(3))).ToString("yyyy-MM-ddTHH:mm:ssK"),
            $"Change {index}");

    private static GitCommitRange Range(int count, string author = "Alex Morgan") =>
        new("h", "u", Enumerable.Range(0, Math.Min(count, SyncCardRules.RowLimit)).Select(index => Commit(index, author)).ToArray(), count);

    private static SyncCardContent Build(RepositoryStatus status, SyncCardData? data = null, IReadOnlyList<string>? remotes = null,
        bool isWorktree = true, bool showReading = false, bool failed = false) =>
        SyncCardRules.Build(SyncRules.Compute(status, isWorktree, remotes ?? Origin), status, isWorktree, data, showReading, failed, Now);

    [Theory]
    [InlineData(1, "1 commit to push to origin/feature/x", "1 commit on origin/feature/x", "1 commit not on any remote")]
    [InlineData(2, "2 commits to push to origin/feature/x", "2 commits on origin/feature/x", "2 commits not on any remote")]
    [InlineData(1200, "1,200 commits to push to origin/feature/x", "1,200 commits on origin/feature/x", "1,200 commits not on any remote")]
    public void Headers_count_in_singular_and_plural(int count, string push, string pull, string unpublished)
    {
        using var culture = new CultureScope("en-US");
        Assert.Equal(push, SyncCardRules.ToPush(count, "origin/feature/x"));
        Assert.Equal(pull, SyncCardRules.ToPull(count, "origin/feature/x"));
        Assert.Equal(unpublished, SyncCardRules.NotOnAnyRemote(count));
        Assert.Equal($"and {count:N0} more", SyncCardRules.More(count));
    }

    [Theory]
    [InlineData(1, 0, "origin/main", "main", null, SyncCardKind.Ahead)]
    [InlineData(0, 3, "origin/main", "main", null, SyncCardKind.Behind)]
    [InlineData(2, 3, "origin/main", "main", null, SyncCardKind.Diverged)]
    [InlineData(0, 0, "origin/main", "main", null, SyncCardKind.UpToDate)]
    [InlineData(0, 0, null, "main", null, SyncCardKind.Publish)]
    [InlineData(0, 0, null, null, null, SyncCardKind.Message)]
    [InlineData(2, 3, "origin/main", "main", "Merge in progress", SyncCardKind.Message)]
    public void The_card_follows_the_verb(int ahead, int behind, string? upstream, string? branch, string? operation, SyncCardKind kind)
    {
        var status = Status(ahead, behind, upstream, branch, operation: operation);
        Assert.Equal(kind, SyncRules.Compute(status, true, Origin).Card);
    }

    [Fact]
    public void Ahead_lists_up_to_six_commits_with_id_and_age_and_counts_the_rest()
    {
        var content = Build(Status(ahead: 10), new SyncCardData(Range(10), null, null, null, null));
        var section = Assert.Single(content.Sections);
        Assert.Equal("IconArrowUp", section.Icon);
        Assert.Equal("10 commits to push to origin/feature/x", section.Header);
        // Shown as the lead and the upstream's name, which trims in the middle.
        Assert.Equal(("10 commits to push to", "origin/feature/x", true), (section.Lead, section.Name, section.HasName));
        Assert.Equal(7, section.Rows.Count);
        Assert.All(section.Rows.Take(6), row => Assert.Equal(SyncCardRowKind.Commit, row.Kind));
        Assert.Equal("Change 0", section.Rows[0].Text);
        Assert.Equal("a1b2c3d", section.Rows[0].ShortId);
        Assert.Equal("", section.Rows[0].AuthorPart);
        Assert.Equal(" · 3 h", section.Rows[0].AgePart);
        Assert.Equal(new SyncCardRow(SyncCardRowKind.More, "and 4 more"), section.Rows[6]);
        Assert.Null(content.Footer);

        var two = Assert.Single(Build(Status(ahead: 2), new SyncCardData(Range(2), null, null, null, null)).Sections);
        Assert.Equal(2, two.Rows.Count);
        Assert.DoesNotContain(two.Rows, row => row.IsMore);
    }

    [Fact]
    public void Behind_names_the_authors_of_the_commits_to_pull()
    {
        var content = Build(Status(behind: 3), new SyncCardData(null, Range(3, "Mira Okafor"), null, null, null));
        var section = Assert.Single(content.Sections);
        Assert.Equal("IconArrowDown", section.Icon);
        Assert.Equal("3 commits on origin/feature/x", section.Header);
        Assert.Equal("Mira Okafor · ", section.Rows[0].AuthorPart);
        Assert.Equal("Change 0, Mira Okafor · a1b2c3d · 3 h", section.Rows[0].ToString());
        Assert.Equal("1 commit on origin/feature/x",
            Assert.Single(Build(Status(behind: 1), new SyncCardData(null, Range(1), null, null, null)).Sections).Header);
    }

    [Fact]
    public void Diverged_shows_pull_first_and_says_what_the_resolve_verb_does()
    {
        var status = Status(ahead: 2, behind: 3);
        var state = SyncRules.Compute(status, true, Origin);
        var content = Build(status, new SyncCardData(Range(2), Range(3, "Mira Okafor"), null, null, null));
        Assert.Equal(["3 commits on origin/feature/x", "2 commits to push to origin/feature/x"], content.Sections.Select(section => section.Header));
        Assert.True(content.Sections[0].IsFirst);
        Assert.True(content.Sections[1].HasSeparator);
        Assert.Equal(SyncCardRules.DivergedAdvice, content.Footer);
        // The footer agrees with the button: Resolve opens a terminal, and Pull cannot fast-forward a diverged branch.
        Assert.Equal(SyncVerb.Resolve, state.Verb);
        Assert.False(state.CanPull);
        Assert.Contains("cannot fast-forward", state.PullBlocked, StringComparison.Ordinal);
        Assert.DoesNotContain("Pull first", content.Footer, StringComparison.Ordinal);
        Assert.Contains("terminal", content.Footer, StringComparison.Ordinal);
    }

    [Fact]
    public void Up_to_date_says_when_the_repository_last_fetched()
    {
        var status = Status(upstream: "origin/main", branch: "main");
        var tips = new GitSyncTips("h", "u");
        var fetched = Build(status, new SyncCardData(null, null, null, Now - TimeSpan.FromMinutes(12), tips));
        Assert.Empty(fetched.Sections);
        Assert.Equal("Up to date with origin/main", fetched.Line);
        Assert.Equal("Fetched 12 min ago", fetched.Detail);
        Assert.Equal("Fetched just now", Build(status, new SyncCardData(null, null, null, Now - TimeSpan.FromSeconds(20), tips)).Detail);
        Assert.Equal("Fetched 3 h ago", Build(status, new SyncCardData(null, null, null, Now - TimeSpan.FromHours(3.5), tips)).Detail);
        Assert.Equal("Not fetched yet", Build(status, new SyncCardData(null, null, null, null, tips)).Detail);
        // Before the read the detail keeps its line, empty.
        Assert.Equal("", Build(status).Detail);
        // The upstream's ref is gone: not "up to date".
        Assert.Equal("origin/main is gone", Build(status, new SyncCardData(null, null, null, null, tips with { Upstream = null })).Line);
    }

    [Fact]
    public void Publish_counts_the_commits_no_remote_has()
    {
        var status = Status(upstream: null);
        var state = SyncRules.Compute(status, true, Origin);
        Assert.Equal(SyncVerb.Publish, state.Verb);
        Assert.Equal("", state.Counts);
        Assert.Equal("3 commits not on any remote",
            Assert.Single(Build(status, new SyncCardData(null, null, Range(3) with { Upstream = null }, null, null)).Sections).Header);
        Assert.Equal("Every commit is on a remote",
            Assert.Single(Build(status, new SyncCardData(null, null, GitCommitRange.None, null, null)).Sections).Header);
        var before = Assert.Single(Build(status).Sections);
        Assert.Equal("Commits not on any remote", before.Header);
        Assert.Equal(("Commits not on any remote", false), (before.Lead, before.HasName));
    }

    [Fact]
    public void Other_states_show_one_line_in_the_tooltip_words()
    {
        Assert.Equal("Add a remote to publish this repository", Build(Status(upstream: null), remotes: []).Line);
        Assert.Equal(SyncRules.ReadingRemotes, SyncCardRules.Build(SyncRules.Compute(Status(upstream: null), true, null), Status(upstream: null),
            true, null, false, false, Now).Line);
        Assert.Equal("Detached HEAD", Build(Status(upstream: null, branch: null)).Line);
        Assert.Equal("Bare repository", Build(Status(upstream: null, branch: null), isWorktree: false).Line);
        Assert.Equal("Merge in progress. Continue in a terminal", Build(Status(1, 1, operation: "Merge in progress")).Line);
        Assert.Equal("This branch has no commits yet", Build(Status(upstream: null, head: null)).Line);
        Assert.All(new[] { Build(Status(upstream: null, branch: null)), Build(Status(upstream: null), remotes: []) }, content =>
        {
            Assert.Equal(SyncCardKind.Message, content.Kind);
            Assert.Empty(content.Sections);
            Assert.Null(content.Detail);
        });
    }

    [Fact]
    public void While_reading_the_rows_keep_their_height_and_a_failed_read_is_one_line()
    {
        var waiting = Assert.Single(Build(Status(ahead: 9)).Sections);
        Assert.Equal(7, waiting.Rows.Count);
        Assert.All(waiting.Rows.Take(6), row => Assert.Equal(SyncCardRowKind.Blank, row.Kind));
        Assert.True(waiting.Rows[6].IsMore);
        var reading = Assert.Single(Build(Status(ahead: 2), showReading: true).Sections);
        Assert.Equal([SyncCardRowKind.Note, SyncCardRowKind.Blank], reading.Rows.Select(row => row.Kind));
        Assert.Equal("Reading commits…", reading.Rows[0].Text);

        var failed = Build(Status(ahead: 2, behind: 3), new SyncCardData(Range(2), Range(3), null, null, null), failed: true);
        Assert.Equal([SyncCardRules.ReadFailed], failed.Sections.SelectMany(section => section.Rows).Select(row => row.Text));
        Assert.Equal(2, failed.Sections.Count);
    }

    [Fact]
    public void The_summary_says_what_the_card_says()
    {
        using var culture = new CultureScope("en-US");
        string Summary(RepositoryStatus status, IReadOnlyList<string>? remotes = null, bool isWorktree = true) =>
            SyncRules.Compute(status, isWorktree, remotes ?? Origin).Summary;
        Assert.Equal("2 commits to push, 3 to pull from origin/feature/x", Summary(Status(2, 3)));
        Assert.Equal("1 commit to push, 1 to pull from origin/feature/x", Summary(Status(1, 1)));
        Assert.Equal("1 commit to push to origin/feature/x", Summary(Status(ahead: 1)));
        Assert.Equal("3 commits to pull from origin/feature/x", Summary(Status(behind: 3)));
        Assert.Equal("Up to date with origin/feature/x", Summary(Status()));
        Assert.Equal("Publish feature/x to a remote and track it", Summary(Status(upstream: null)));
        Assert.Equal("Detached HEAD", Summary(Status(upstream: null, branch: null)));
        Assert.Equal("Add a remote to publish this repository", Summary(Status(upstream: null), []));
        Assert.Equal("", SyncRules.Compute(null, true, Origin).Summary);
    }

    [Theory]
    [InlineData(20, "just now")]
    [InlineData(60 * 12, "12 min")]
    [InlineData(3600 * 3, "3 h")]
    [InlineData(86400 * 2, "2 d")]
    [InlineData(86400 * 65, "2 mo")]
    [InlineData(86400 * 800, "2 y")]
    public void Ages_are_short(int seconds, string expected) =>
        Assert.Equal(expected, RelativeTimeFormatter.Short(TimeSpan.FromSeconds(seconds)));

    private sealed class CultureScope : IDisposable
    {
        private readonly System.Globalization.CultureInfo _previous = System.Globalization.CultureInfo.CurrentCulture;

        public CultureScope(string name) => System.Globalization.CultureInfo.CurrentCulture = new System.Globalization.CultureInfo(name);

        public void Dispose() => System.Globalization.CultureInfo.CurrentCulture = _previous;
    }
}

/// <summary>When the card opens and closes, and how its read behaves, on a hand-advanced clock with a scripted reader.</summary>
public sealed class SyncCardTimingTests : IDisposable
{
    private readonly ManualTime _time = new();
    private readonly PumpDispatcher _ui = new();
    private readonly GitRepository _git = new(GitSandbox.Git);
    private readonly List<(SyncCardNeeds Needs, TaskCompletionSource<SyncCardData> Result)> _reads = [];
    private readonly SyncCardViewModel _card;

    public SyncCardTimingTests()
    {
        _card = new SyncCardViewModel(_ui, _time, () => 1, (_, needs, _, token) =>
        {
            var result = new TaskCompletionSource<SyncCardData>(TaskCreationOptions.RunContinuationsAsynchronously);
            token.Register(() => result.TrySetCanceled());
            lock (_reads)
                _reads.Add((needs, result));
            return result.Task;
        });
        _card.Update(Session(ahead: 2), State(ahead: 2));
    }

    public void Dispose() => _git.Dispose();

    private static RepositoryStatus Status(int ahead, int behind = 0) =>
        new("0123456789012345678901234567890123456789", "feature/x", "origin/feature/x", ahead, behind, [], null);

    private WorkspaceSession Session(int ahead, int behind = 0) =>
        new(_git, new RepositoryLocation(@"C:\r\.git", @"C:\r\.git", @"C:\r", false), Status(ahead, behind), "r", "r", "feature/x", @"C:\r");

    private static SyncState State(int ahead, int behind = 0) => SyncRules.Compute(Status(ahead, behind), true, ["origin"]);

    private int Reads { get { lock (_reads) return _reads.Count; } }

    /// <summary>The read starts on a worker: waits until <paramref name="count"/> reads have begun (and no more after a moment).</summary>
    private void WaitReads(int count)
    {
        // 30 s, not 5: the read starts on a pool thread, which a busy thread pool on a CI runner delayed past 5 s once
        // (Windows, 62e2d57). A pass returns as soon as the read begins.
        Assert.True(_ui.RunUntil(() => Reads >= count, 30_000), $"{Reads} reads");
        _ui.Drain(20);
        Assert.Equal(count, Reads);
    }

    private void Advance(int milliseconds)
    {
        _time.Advance(TimeSpan.FromMilliseconds(milliseconds));
        _ui.Drain(5);
    }

    private void Answer(int index, SyncCardData data)
    {
        TaskCompletionSource<SyncCardData> result;
        lock (_reads)
            result = _reads[index].Result;
        result.SetResult(data);
        Assert.True(_ui.RunUntil(() => !_card.IsReading, 5_000));
    }

    private static SyncCardData Outgoing(int count) =>
        new(new GitCommitRange("0123456789012345678901234567890123456789", "u",
            Enumerable.Range(0, count).Select(index => new Commit($"{index}".PadRight(40, 'b'), [], "Alex Morgan",
                "2026-12-05T09:00:00Z", $"Local {index}")).ToArray(), count), null, null, null,
            new GitSyncTips("0123456789012345678901234567890123456789", "u"));

    [Fact]
    public void Resting_350_ms_on_the_segment_opens_it_and_leaving_both_closes_it_150_ms_later()
    {
        _card.PointerEnteredButton();
        Advance(349);
        Assert.False(_card.IsOpen);
        Assert.Equal(0, Reads);
        Advance(1);
        Assert.True(_card.IsOpen);
        WaitReads(1);
        Assert.Equal(SyncCardNeeds.Outgoing, _reads[0].Needs);

        // From the segment onto the card within 150 ms: it stays.
        _card.PointerExitedButton();
        Advance(100);
        _card.PointerEnteredCard();
        Advance(500);
        Assert.True(_card.IsOpen);
        _card.PointerExitedCard();
        Advance(149);
        Assert.True(_card.IsOpen);
        Advance(1);
        Assert.False(_card.IsOpen);
    }

    [Fact]
    public void A_short_visit_never_opens_it_and_reads_nothing()
    {
        _card.PointerEnteredButton();
        Advance(300);
        _card.PointerExitedButton();
        Advance(1_000);
        Assert.False(_card.IsOpen);
        WaitReads(0);
    }

    [Fact]
    public void Keyboard_focus_opens_it_after_600_ms_and_keeps_it_open()
    {
        _card.KeyboardFocusEntered();
        Advance(599);
        Assert.False(_card.IsOpen);
        Advance(1);
        Assert.True(_card.IsOpen);
        Advance(2_000);
        Assert.True(_card.IsOpen);
        _card.KeyboardFocusLeft();
        Advance(150);
        Assert.False(_card.IsOpen);
    }

    [Fact]
    public void A_dismissed_card_reopens_only_after_the_pointer_left_and_came_back()
    {
        _card.PointerEnteredButton();
        Advance(350);
        _card.Dismiss();
        Assert.False(_card.IsOpen);
        Advance(1_000);
        Assert.False(_card.IsOpen);
        _card.PointerExitedButton();
        _card.PointerEnteredButton();
        Advance(350);
        Assert.True(_card.IsOpen);
    }

    [Fact]
    public void The_menu_and_the_card_are_never_open_together()
    {
        _card.PointerEnteredButton();
        Advance(350);
        Assert.True(_card.IsOpen);
        _card.MenuOpened();
        Assert.False(_card.IsOpen);
        _card.PointerExitedButton();
        _card.PointerEnteredButton();
        Advance(1_000);
        Assert.False(_card.IsOpen);
        // Where the menu's overlay held the pointer, it comes back to the segment as the menu closes: no card.
        _card.PointerExitedButton();
        _card.MenuClosed();
        _card.PointerEnteredButton();
        Advance(1_000);
        Assert.False(_card.IsOpen);
        // A later visit opens it again.
        _card.PointerExitedButton();
        _card.PointerEnteredButton();
        Advance(350);
        Assert.True(_card.IsOpen);
    }

    [Fact]
    public void A_slow_read_says_reading_after_150_ms_and_the_rows_replace_it()
    {
        _card.PointerEnteredButton();
        Advance(350);
        WaitReads(1);
        var rows = Assert.Single(_card.Content.Sections).Rows;
        Assert.Equal([SyncCardRowKind.Blank, SyncCardRowKind.Blank], rows.Select(row => row.Kind));
        Advance(149);
        Assert.DoesNotContain(Assert.Single(_card.Content.Sections).Rows, row => row.IsNote);
        Advance(1);
        Assert.Equal(SyncCardRules.Reading, Assert.Single(_card.Content.Sections).Rows[0].Text);
        Answer(0, Outgoing(2));
        Assert.Equal(["Local 0", "Local 1"], Assert.Single(_card.Content.Sections).Rows.Select(row => row.Text));
    }

    [Fact]
    public void A_failed_read_is_one_muted_line()
    {
        _card.PointerEnteredButton();
        Advance(350);
        WaitReads(1);
        lock (_reads)
            _reads[0].Result.SetException(new GitException("fatal: bad object", 128));
        Assert.True(_ui.RunUntil(() => !_card.IsReading, 5_000));
        Assert.Equal([SyncCardRules.ReadFailed], Assert.Single(_card.Content.Sections).Rows.Select(row => row.Text));
    }

    [Fact]
    public void A_refresh_reads_again_only_while_open_and_the_latest_read_wins()
    {
        _card.Update(Session(ahead: 2), State(ahead: 2));
        WaitReads(0);
        _card.PointerEnteredButton();
        Advance(350);
        WaitReads(1);
        _card.Update(Session(ahead: 3), State(ahead: 3));
        WaitReads(2);
        Assert.Equal("3 commits to push to origin/feature/x", Assert.Single(_card.Content.Sections).Header);
        Answer(1, Outgoing(3));
        Assert.Equal(3, Assert.Single(_card.Content.Sections).Rows.Count);
        // The first read was cancelled when the second began; its late answer changes nothing.
        lock (_reads)
            Assert.True(_reads[0].Result.Task.IsCanceled);

        // Closed: a refresh reads nothing, and the next open shows the rows that still fit the status at once.
        _card.PointerExitedButton();
        Advance(150);
        Assert.False(_card.IsOpen);
        _card.Update(Session(ahead: 3), State(ahead: 3));
        WaitReads(2);
        _card.PointerEnteredButton();
        Advance(350);
        WaitReads(3);
        Assert.All(Assert.Single(_card.Content.Sections).Rows, row => Assert.True(row.IsCommit));
    }

    [Fact]
    public void Another_checkout_never_shows_the_previous_rows_and_nothing_open_closes_it()
    {
        _card.PointerEnteredButton();
        Advance(350);
        WaitReads(1);
        Answer(0, Outgoing(2));
        Assert.All(Assert.Single(_card.Content.Sections).Rows, row => Assert.True(row.IsCommit));

        // Another worktree with the same counts: its own read, blank rows until then.
        var other = Session(ahead: 2) with { Location = new RepositoryLocation(@"C:\s\.git", @"C:\s\.git", @"C:\s", false) };
        _card.Update(other, State(ahead: 2));
        WaitReads(2);
        Assert.All(Assert.Single(_card.Content.Sections).Rows, row => Assert.Equal(SyncCardRowKind.Blank, row.Kind));

        _card.Update(null, SyncRules.Compute(null, true, ["origin"]));
        Assert.False(_card.IsOpen);
        _card.PointerExitedButton();
        _card.PointerEnteredButton();
        Advance(1_000);
        Assert.False(_card.IsOpen);
    }
}

/// <summary>The card's Git reads and their cache against real repositories.</summary>
public sealed class SyncCardReadsTests
{
    private static async Task<WorkspaceSession> SessionAsync(GitRepository git, string path)
    {
        var location = await git.OpenAsync(path);
        var status = await git.GetStatusAsync(location);
        return new WorkspaceSession(git, location, status, "repo", "repo", status.Branch ?? "", path);
    }

    [Fact]
    public async Task Reopening_over_an_unchanged_branch_reads_no_range_again()
    {
        var (origin, clone) = GitSandbox.Published("cardreads");
        GitSandbox.Commit(clone, "a.txt", "1\n", "Local one");
        GitSandbox.Commit(clone, "a.txt", "2\n", "Local two");
        var other = GitSandbox.CloneOf(origin, "cardreads-other");
        GitSandbox.Run(other, "-c", "user.name=Mira Okafor", "-c", "user.email=mira@example.com", "commit", "--quiet", "--allow-empty",
            "-m", "Remote one");
        GitSandbox.Run(other, "push", "--quiet", "origin", "main");
        GitSandbox.Run(clone, "fetch", "--quiet");
        using var git = new GitRepository(GitSandbox.Git);
        var reads = new SyncCardReads();
        var session = await SessionAsync(git, clone);
        Assert.Equal((2, 1), (session.Status.Ahead, session.Status.Behind));

        var data = await reads.ReadAsync(session, SyncCardNeeds.Outgoing | SyncCardNeeds.Incoming, 1, default);
        Assert.Equal(["Local two", "Local one"], data.Outgoing!.Commits.Select(commit => commit.Subject));
        Assert.Equal("Mira Okafor", Assert.Single(data.Incoming!.Commits).Author);
        Assert.Equal(2, reads.RangeReads);

        var again = await reads.ReadAsync(session, SyncCardNeeds.Outgoing | SyncCardNeeds.Incoming, 2, default);
        Assert.Equal(2, reads.RangeReads);
        Assert.Same(data.Outgoing, again.Outgoing);

        // A new commit moves HEAD: the push side is read again, the pull side is not cached for the new HEAD either.
        GitSandbox.Commit(clone, "a.txt", "3\n", "Local three");
        session = await SessionAsync(git, clone);
        var moved = await reads.ReadAsync(session, SyncCardNeeds.Outgoing, 3, default);
        Assert.Equal(3, moved.Outgoing!.Count);
        Assert.Equal(3, reads.RangeReads);
    }

    [Fact]
    public async Task Unpublished_commits_are_read_again_after_a_refresh()
    {
        var (_, clone) = GitSandbox.Published("cardpublish");
        GitSandbox.Run(clone, "checkout", "--quiet", "-b", "feature/x");
        GitSandbox.Commit(clone, "b.txt", "1\n", "Not published");
        using var git = new GitRepository(GitSandbox.Git);
        var reads = new SyncCardReads();
        var session = await SessionAsync(git, clone);
        var first = await reads.ReadAsync(session, SyncCardNeeds.Unpublished, 5, default);
        Assert.Equal("Not published", Assert.Single(first.Unpublished!.Commits).Subject);
        await reads.ReadAsync(session, SyncCardNeeds.Unpublished, 5, default);
        Assert.Equal(1, reads.RangeReads);
        await reads.ReadAsync(session, SyncCardNeeds.Unpublished, 6, default);
        Assert.Equal(2, reads.RangeReads);
    }

    [Fact]
    public async Task Up_to_date_reads_the_last_fetch_and_whether_the_upstream_resolves()
    {
        var (_, clone) = GitSandbox.Published("cardfetch");
        using var git = new GitRepository(GitSandbox.Git);
        var reads = new SyncCardReads();
        var session = await SessionAsync(git, clone);
        var before = await reads.ReadAsync(session, SyncCardNeeds.Fetch, 1, default);
        Assert.Null(before.FetchedAt);
        Assert.NotNull(before.Tips?.Upstream);
        GitSandbox.Run(clone, "fetch", "--quiet");
        var after = await reads.ReadAsync(session, SyncCardNeeds.Fetch, 2, default);
        Assert.NotNull(after.FetchedAt);
        Assert.Equal(0, reads.RangeReads);
    }
}
