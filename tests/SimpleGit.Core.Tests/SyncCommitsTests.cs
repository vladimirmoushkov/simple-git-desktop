namespace SimpleGit.Core.Tests;

/// <summary>
/// The commits card's reads must equal Git: <see cref="GitRepository.ReadSyncTipsAsync"/> equals
/// <c>git rev-parse --verify HEAD^{commit}</c> and <c>@{upstream}^{commit}</c> on both routes, and the ranges equal
/// <c>git log HEAD..@{upstream}</c>, <c>git log @{upstream}..HEAD</c> and <c>git log HEAD --not --remotes</c>.
/// </summary>
public sealed class SyncCommitsTests
{
    private static Task<GitRepository> CoreAsync(bool native) =>
        TestEnvironment.CoreAsync(options => options.SyncTips = native ? ReadRoute.Auto : ReadRoute.Command);

    /// <summary>(ID, author, subject) of <c>git log</c> over <paramref name="range"/>, newest first.</summary>
    private static (string Id, string Author, string Subject)[] Expected(string repo, params string[] range) =>
        Sandbox.Run(repo, ["log", "-z", "--format=%H%x00%an%x00%s", .. range, "--"])
            .Split('\0').Chunk(3).Where(fields => fields.Length == 3)
            .Select(fields => (fields[0].Trim('\n'), fields[1], fields[2])).ToArray();

    private static (string Id, string Author, string Subject)[] Rows(GitCommitRange range) =>
        range.Commits.Select(commit => (commit.Id, commit.Author, commit.Subject)).ToArray();

    /// <summary>
    /// Git 2.39 (Debian 12, Apple's Command Line Tools) answers <c>rev-parse --verify --quiet @{upstream}</c> on a branch
    /// without an upstream, and on a detached HEAD, with exit 128 and a message instead of a quiet exit 1: the command
    /// route reads that as "no upstream", not as an error. Newer Git cannot produce these answers, so they are pinned here.
    /// </summary>
    [Theory]
    [InlineData("fatal: no upstream configured for branch 'docs/getting-started'\n", true)]
    [InlineData("fatal: HEAD does not point to a branch\n", true)]
    [InlineData("fatal: upstream branch 'refs/heads/main' not stored as a remote-tracking branch\n", true)]
    [InlineData("fatal: not a git repository (or any of the parent directories): .git\n", false)]
    [InlineData("fatal: bad object HEAD\n", false)]
    public void Older_Git_missing_upstream_answers_mean_no_upstream(string error, bool missing) =>
        Assert.Equal(missing, GitRepository.IsMissingUpstream(error));

    private static string? RevParse(string repo, string name)
    {
        try { return Sandbox.Run(repo, "rev-parse", "--verify", "--quiet", name).Trim(); }
        catch (InvalidOperationException) { return null; }
    }

    /// <summary>A bare remote and a clone tracking origin/main with two published commits.</summary>
    private static (string Remote, string Local) Setup(Sandbox sandbox)
    {
        var remote = sandbox.Path("remote.git");
        Sandbox.Run(sandbox.Root, "init", "--quiet", "--bare", "--initial-branch=main", remote);
        var local = sandbox.Init("local");
        sandbox.Write(local, "base.txt", "0\n");
        sandbox.Commit(local, "published 0");
        sandbox.Write(local, "base.txt", "1\n");
        sandbox.Commit(local, "published 1");
        Sandbox.Run(local, "remote", "add", "origin", remote);
        Sandbox.Run(local, "push", "--quiet", "-u", "origin", "main");
        return (remote, local);
    }

    /// <summary>Another clone pushes <paramref name="count"/> commits by Mira Okafor; the local clone fetches them.</summary>
    private static void RemoteGains(Sandbox sandbox, string remote, string local, int count)
    {
        var other = sandbox.Path($"other-{Guid.NewGuid():N}"[..14]);
        Sandbox.Run(sandbox.Root, "clone", "--quiet", remote, other);
        for (var index = 0; index < count; index++)
        {
            sandbox.Write(other, "remote.txt", $"{index}\n");
            Sandbox.Run(other, "add", "-A");
            Sandbox.Run(other, "-c", "user.name=Mira Okafor", "-c", "user.email=mira@example.com", "commit", "--quiet",
                "-m", $"Remote change {index}");
        }
        Sandbox.Run(other, "push", "--quiet", "origin", "main");
        Sandbox.Run(local, "fetch", "--quiet");
    }

    private static void LocalCommits(Sandbox sandbox, string local, int count)
    {
        for (var index = 0; index < count; index++)
        {
            sandbox.Write(local, "local.txt", $"{index}\n");
            sandbox.Commit(local, $"Local change {index}");
        }
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task Ahead_lists_what_a_push_sends(bool native)
    {
        using var sandbox = new Sandbox();
        var (_, local) = Setup(sandbox);
        LocalCommits(sandbox, local, 2);
        using var core = await CoreAsync(native);
        var location = await core.OpenAsync(local);

        var tips = await core.ReadSyncTipsAsync(location);
        Assert.Equal(new GitSyncTips(RevParse(local, "HEAD^{commit}"), RevParse(local, "@{upstream}^{commit}")), tips);
        var outgoing = await core.ListOutgoingCommitsAsync(location);
        Assert.Equal(Expected(local, "@{upstream}..HEAD"), Rows(outgoing));
        Assert.Equal(2, outgoing.Count);
        Assert.False(outgoing.Truncated);
        Assert.Equal((tips.Head, tips.Upstream), (outgoing.Head, outgoing.Upstream));
        Assert.All(outgoing.Commits, commit => Assert.True(DateTimeOffset.TryParse(commit.Date, out _)));
        var incoming = await core.ListIncomingCommitsAsync(location);
        Assert.Empty(incoming.Commits);
        Assert.Equal(0, incoming.Count);
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task Behind_lists_what_a_pull_brings_with_the_authors(bool native)
    {
        using var sandbox = new Sandbox();
        var (remote, local) = Setup(sandbox);
        RemoteGains(sandbox, remote, local, 3);
        using var core = await CoreAsync(native);
        var location = await core.OpenAsync(local);

        var incoming = await core.ListIncomingCommitsAsync(location);
        Assert.Equal(Expected(local, "HEAD..@{upstream}"), Rows(incoming));
        Assert.Equal(3, incoming.Count);
        Assert.All(incoming.Commits, commit => Assert.Equal("Mira Okafor", commit.Author));
        Assert.Equal("Remote change 2", incoming.Commits[0].Subject);
        Assert.Empty((await core.ListOutgoingCommitsAsync(location)).Commits);
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task A_diverged_branch_lists_both_sides(bool native)
    {
        using var sandbox = new Sandbox();
        var (remote, local) = Setup(sandbox);
        RemoteGains(sandbox, remote, local, 3);
        LocalCommits(sandbox, local, 2);
        using var core = await CoreAsync(native);
        var location = await core.OpenAsync(local);
        var status = await core.GetStatusAsync(location);
        Assert.Equal((2, 3), (status.Ahead, status.Behind));

        var outgoing = await core.ListOutgoingCommitsAsync(location);
        var incoming = await core.ListIncomingCommitsAsync(location);
        Assert.Equal(Expected(local, "@{upstream}..HEAD"), Rows(outgoing));
        Assert.Equal(Expected(local, "HEAD..@{upstream}"), Rows(incoming));
        Assert.Equal((status.Ahead, status.Behind), (outgoing.Count, incoming.Count));
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task More_commits_than_the_limit_keep_the_newest_and_count_them_all(bool native)
    {
        using var sandbox = new Sandbox();
        var (remote, local) = Setup(sandbox);
        RemoteGains(sandbox, remote, local, 9);
        using var core = await CoreAsync(native);
        var location = await core.OpenAsync(local);

        var incoming = await core.ListIncomingCommitsAsync(location, limit: 6);
        Assert.Equal(Expected(local, "--max-count=6", "HEAD..@{upstream}"), Rows(incoming));
        Assert.Equal(9, incoming.Count);
        Assert.True(incoming.Truncated);
        // Exactly the limit: not truncated, one process.
        var exact = await core.ListIncomingCommitsAsync(location, limit: 9);
        Assert.Equal(9, exact.Commits.Count);
        Assert.False(exact.Truncated);
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task No_upstream_detached_unborn_and_a_gone_upstream_have_no_range(bool native)
    {
        using var sandbox = new Sandbox();
        using var core = await CoreAsync(native);

        var unborn = sandbox.Init("unborn");
        var location = await core.OpenAsync(unborn);
        Assert.Equal(GitSyncTips.None, await core.ReadSyncTipsAsync(location));
        Assert.Empty((await core.ListIncomingCommitsAsync(location)).Commits);
        Assert.Equal(GitCommitRange.None, await core.ListUnpublishedCommitsAsync(location));

        var (_, local) = Setup(sandbox);
        location = await core.OpenAsync(local);
        Sandbox.Run(local, "checkout", "--quiet", "-b", "topic");
        LocalCommits(sandbox, local, 1);
        var tips = await core.ReadSyncTipsAsync(location);
        Assert.Equal(new GitSyncTips(RevParse(local, "HEAD^{commit}"), null), tips);
        Assert.Equal(0, (await core.ListOutgoingCommitsAsync(location)).Count);

        Sandbox.Run(local, "checkout", "--quiet", "--detach", "main");
        Assert.Equal(new GitSyncTips(RevParse(local, "HEAD^{commit}"), null), await core.ReadSyncTipsAsync(location));
        Assert.Equal(0, (await core.ListIncomingCommitsAsync(location)).Count);

        // The upstream's ref is gone (deleted on the remote and pruned): Git's @{upstream} does not resolve.
        Sandbox.Run(local, "checkout", "--quiet", "main");
        Sandbox.Run(local, "update-ref", "-d", "refs/remotes/origin/main");
        Assert.Equal(new GitSyncTips(RevParse(local, "HEAD^{commit}"), null), await core.ReadSyncTipsAsync(location));
        Assert.Equal(0, (await core.ListIncomingCommitsAsync(location)).Count);
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task Unpublished_commits_are_those_on_no_remote(bool native)
    {
        using var sandbox = new Sandbox();
        var (_, local) = Setup(sandbox);
        Sandbox.Run(local, "checkout", "--quiet", "-b", "feature/x");
        using var core = await CoreAsync(native);
        var location = await core.OpenAsync(local);
        // A new branch at a published commit: nothing to publish but the branch itself.
        Assert.Equal(0, (await core.ListUnpublishedCommitsAsync(location)).Count);

        LocalCommits(sandbox, local, 8);
        var unpublished = await core.ListUnpublishedCommitsAsync(location);
        Assert.Equal(Expected(local, "--max-count=6", "HEAD", "--not", "--remotes"), Rows(unpublished));
        Assert.Equal(8, unpublished.Count);
        Assert.Null(unpublished.Upstream);
        Assert.Equal(RevParse(local, "HEAD^{commit}"), unpublished.Head);

        // Pushing some of them elsewhere (another remote-tracking branch) leaves the rest.
        Sandbox.Run(local, "push", "--quiet", "origin", "HEAD~3:refs/heads/shared");
        unpublished = await core.ListUnpublishedCommitsAsync(location);
        Assert.Equal(Expected(local, "HEAD", "--not", "--remotes"), Rows(unpublished));
        Assert.Equal(3, unpublished.Count);
    }

    [Fact]
    public async Task The_last_fetch_is_the_newest_FETCH_HEAD_of_the_repository_and_its_worktrees()
    {
        using var sandbox = new Sandbox();
        var (_, local) = Setup(sandbox);
        using var core = await TestEnvironment.CoreAsync();
        var main = await core.OpenAsync(local);
        Assert.Null(GitRepository.ReadLastFetchTime(main));

        // A fetch in a linked worktree writes FETCH_HEAD in that worktree's Git directory.
        var linked = sandbox.Path("linked");
        Sandbox.Run(local, "worktree", "add", "--quiet", "-b", "linked", linked);
        Sandbox.Run(linked, "fetch", "--quiet", "origin");
        var written = File.GetLastWriteTimeUtc(Path.Combine(local, ".git", "worktrees", "linked", "FETCH_HEAD"));
        Assert.Equal(written, GitRepository.ReadLastFetchTime(main)?.UtcDateTime);
        Assert.Equal(written, GitRepository.ReadLastFetchTime(await core.OpenAsync(linked))?.UtcDateTime);

        // A later fetch in the main checkout is newer.
        File.SetLastWriteTimeUtc(Path.Combine(local, ".git", "worktrees", "linked", "FETCH_HEAD"), written.AddHours(-2));
        Sandbox.Run(local, "fetch", "--quiet", "origin");
        Assert.Equal(File.GetLastWriteTimeUtc(Path.Combine(local, ".git", "FETCH_HEAD")), GitRepository.ReadLastFetchTime(main)?.UtcDateTime);
    }
}
