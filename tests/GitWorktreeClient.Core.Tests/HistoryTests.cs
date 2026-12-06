namespace GitWorktreeClient.Core.Tests;

/// <summary>The in-process first History pages must equal `git log` (order, parents, author, date, subject).</summary>
public sealed class HistoryTests
{
    private static string GitLog(string repo, string tip, int count) =>
        Sandbox.Run(repo, "-c", "core.quotepath=false", "log", "-z", "--no-notes", "--format=%H%x00%P%x00%an%x00%aI%x00%s",
            "--encoding=UTF-8", $"--max-count={count}", tip, "--");

    private static string Describe(IEnumerable<Commit> commits) =>
        string.Concat(commits.Select(commit => $"{commit.Id}\0{string.Join(' ', commit.Parents)}\0{commit.Author}\0{commit.Date}\0{commit.Subject}\0"));

    private static async Task AssertHistoryAsync(GitRepository core, string repo, int pages = 2, int pageSize = 200)
    {
        var location = await core.OpenAsync(repo);
        var tip = Sandbox.Run(repo, "rev-parse", "HEAD").Trim();
        await using var history = core.OpenHistory(location, tip, pageSize);
        var commits = new List<Commit>();
        for (var page = 0; page < pages; page++)
        {
            var items = await history.ReadPageAsync(page);
            commits.AddRange(items.Items);
            if (!items.HasNext)
                break;
        }
        var expected = GitLog(repo, tip, commits.Count);
        Assert.Equal(expected.TrimEnd('\0'), Describe(commits).TrimEnd('\0'));
        Assert.NotNull(core.TryReadRecentHistoryForTests(location, tip)); // the in-process walk really answered
    }

    [Fact]
    public async Task Merges_equal_dates_clock_skew_and_odd_messages_match_git_log()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var counter = 0;
        void CommitAt(long date, string message, string? author, string file)
        {
            sandbox.Write(repo, file, $"{counter++}\n");
            Sandbox.Run(repo, "add", file);
            var messageFile = sandbox.Path($"message-{counter}.txt");
            File.WriteAllText(messageFile, message);
            Sandbox.Run(repo, "-c", $"user.name={author ?? "A U Thor"}", "commit", "--quiet", "--cleanup=verbatim", "--allow-empty-message",
                $"--date={date} +0530", "-F", messageFile);
        }

        Environment.SetEnvironmentVariable("GIT_COMMITTER_DATE", null);
        string Commit(long date, string message, string? author = null, string file = "f.txt")
        {
            Environment.SetEnvironmentVariable("GIT_COMMITTER_DATE", $"{date} -0700");
            try { CommitAt(date, message, author, file); }
            finally { Environment.SetEnvironmentVariable("GIT_COMMITTER_DATE", null); }
            return Sandbox.Run(repo, "rev-parse", "HEAD").Trim();
        }

        Commit(1_600_000_000, "root");
        for (var index = 0; index < 30; index++)
            Commit(1_600_000_100 + index * 10, $"line {index}\n\nbody");
        Commit(1_600_001_000, "\n\n  leading blank lines and indent  \nsecond line of the subject\t\n\nbody\n");
        Commit(1_600_001_000, "same date as the previous commit\r\nwith CRLF\r\n\r\nbody");
        Commit(1_600_000_500, "clock skew: older than its parent");
        Commit(1_600_001_100, "", "Ünïcødé Äuthor");
        var main = Sandbox.Run(repo, "rev-parse", "HEAD").Trim();
        for (var branch = 0; branch < 3; branch++)
        {
            Sandbox.Run(repo, "checkout", "--quiet", "-b", $"b{branch}", $"{main}~{5 + branch * 3}");
            for (var index = 0; index < 6; index++)
                Commit(1_600_000_200 + branch * 50 + index * 37, $"branch {branch} commit {index}", file: $"b{branch}.txt");
        }
        Sandbox.Run(repo, "checkout", "--quiet", "main");
        Environment.SetEnvironmentVariable("GIT_COMMITTER_DATE", "1600002000 +0000");
        try
        {
            Sandbox.Run(repo, "merge", "--quiet", "--no-edit", "b0");
            Sandbox.Run(repo, "merge", "--quiet", "--no-edit", "-s", "ours", "b1", "b2");
        }
        finally { Environment.SetEnvironmentVariable("GIT_COMMITTER_DATE", null); }
        for (var index = 0; index < 5; index++)
            Commit(1_600_002_000, $"after merges {index} (same date as the merges)");

        using var core = await TestEnvironment.CoreAsync();
        await AssertHistoryAsync(core, repo);
        await AssertHistoryAsync(core, repo, pages: 4, pageSize: 7); // pages cross the native/`git log --skip` boundary
    }

    [Theory]
    [InlineData("C:\\dev\\gwc-fixtures\\medium\\repo")]
    [InlineData("C:\\dev\\gwc-fixtures\\large\\repo")]
    public async Task Fixture_first_pages_match_git_log(string fixture)
    {
        if (!Directory.Exists(fixture))
            Assert.Skip($"fixture {fixture} is not present");
        using var core = await TestEnvironment.CoreAsync();
        await AssertHistoryAsync(core, fixture, pages: 2);
    }

    [Fact]
    public async Task Search_by_commit_id_matches_rev_parse_and_git_log_without_a_process()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var ids = new List<string>();
        for (var index = 0; index < 12; index++)
        {
            sandbox.Write(repo, "f.txt", $"{index}\n");
            Sandbox.Run(repo, "add", "f.txt");
            Sandbox.Run(repo, "commit", "--quiet", "-m", $"commit {index}\n\nbody {index}");
            ids.Add(Sandbox.Run(repo, "rev-parse", "HEAD").Trim());
        }
        // A branch named like another commit's abbreviated ID: Git resolves the ref first, and so must the search.
        var shadowed = ids[2][..8];
        Sandbox.Run(repo, "branch", shadowed, ids[9]);
        // An annotated tag's own ID peels to its commit (^{commit}).
        Sandbox.Run(repo, "tag", "-a", "-m", "annotated", "v1", ids[5]);
        var tagObject = Sandbox.Run(repo, "rev-parse", "v1").Trim();

        using var core = await TestEnvironment.CoreAsync();
        var location = await core.OpenAsync(repo);
        var tip = ids[^1];
        foreach (var query in new[] { ids[3], ids[4][..10], ids[7][..7].ToUpperInvariant(), shadowed, tagObject[..12] })
        {
            var resolved = Sandbox.Run(repo, "rev-parse", "--verify", "--quiet", $"{query}^{{commit}}").Trim();
            var expected = Sandbox.Run(repo, "log", "-z", "--no-notes", "--format=%H%x00%P%x00%an%x00%aI%x00%s", "--encoding=UTF-8",
                "--max-count=1", resolved, "--");
            await using var history = core.OpenHistory(location, tip, 200, search: query);
            var page = await history.ReadPageAsync(0);
            Assert.Equal(expected.TrimEnd('\0'), Describe(page.Items).TrimEnd('\0'));
            Assert.NotNull(core.TryReadCommitByIdForTests(location, query)); // answered in-process
        }
        Assert.Equal(ids[9], core.TryReadCommitByIdForTests(location, shadowed)!.Id);
        // Not an object: no in-process answer, Git searches the messages as before.
        Assert.Null(core.TryReadCommitByIdForTests(location, "deadbeef00"));
    }

    [Fact]
    public void Dates_follow_strict_iso_8601()
    {
        Assert.Equal("2020-09-13T12:26:40Z", GitRepository.GitStrictIsoDate(new DateTimeOffset(2020, 9, 13, 12, 26, 40, TimeSpan.Zero), zulu: true));
        Assert.Equal("2020-09-13T12:26:40+00:00", GitRepository.GitStrictIsoDate(new DateTimeOffset(2020, 9, 13, 12, 26, 40, TimeSpan.Zero), zulu: false));
        Assert.Equal("2020-09-13T12:26:40+05:30", GitRepository.GitStrictIsoDate(new DateTimeOffset(2020, 9, 13, 12, 26, 40, TimeSpan.FromMinutes(330)), zulu: true));
        Assert.Equal("2020-09-13T12:26:40-07:00", GitRepository.GitStrictIsoDate(new DateTimeOffset(2020, 9, 13, 12, 26, 40, TimeSpan.FromHours(-7)), zulu: true));
    }

    [Theory]
    [InlineData("subject", "subject")]
    [InlineData("\n \t\nfirst\nsecond  \n\nbody", "first second")]
    [InlineData("a\r\nb\r\n\r\nc", "a b")]
    [InlineData("  indented\n", "  indented")]
    [InlineData("", "")]
    public void Subjects_follow_format_subject(string message, string subject) =>
        Assert.Equal(subject, GitRepository.GitSubject(message));
}
