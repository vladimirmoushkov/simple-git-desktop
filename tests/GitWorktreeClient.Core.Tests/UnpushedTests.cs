namespace GitWorktreeClient.Core.Tests;

/// <summary>ListUnpushedCommitsAsync must equal <c>git rev-list @{upstream}..HEAD</c>.</summary>
public sealed class UnpushedTests
{
    private static string[] Expected(string repo, int? max = null) =>
        Sandbox.Run(repo, ["rev-list", .. max is { } count ? new[] { $"--max-count={count}" } : [], "@{upstream}..HEAD", "--"])
            .Split('\n', StringSplitOptions.RemoveEmptyEntries);

    /// <summary>A clone tracking origin/main, with <paramref name="published"/> commits pushed.</summary>
    private static (string Remote, string Local) Setup(Sandbox sandbox, int published = 2)
    {
        var remote = sandbox.Path("remote.git");
        Sandbox.Run(sandbox.Root, "init", "--quiet", "--bare", "--initial-branch=main", remote);
        var local = sandbox.Init("local");
        for (var index = 0; index < published; index++)
        {
            sandbox.Write(local, "base.txt", $"{index}\n");
            sandbox.Commit(local, $"published {index}");
        }
        Sandbox.Run(local, "remote", "add", "origin", remote);
        Sandbox.Run(local, "push", "--quiet", "-u", "origin", "main");
        return (remote, local);
    }

    private static async Task<GitUnpushedCommits> ReadAsync(GitRepository core, string repo, int limit = GitRepository.UnpushedCommitLimit) =>
        await core.ListUnpushedCommitsAsync(await core.OpenAsync(repo), limit);

    [Fact]
    public async Task A_linear_branch_ahead_by_three()
    {
        using var sandbox = new Sandbox();
        var (_, local) = Setup(sandbox);
        for (var index = 0; index < 3; index++)
        {
            sandbox.Write(local, "a.txt", $"{index}\n");
            sandbox.Commit(local, $"local {index}");
        }
        using var core = await TestEnvironment.CoreAsync();
        var result = await ReadAsync(core, local);
        Assert.Equal(Expected(local), result.Ids);
        Assert.Equal(3, result.Ids.Count);
        Assert.False(result.Truncated);
    }

    [Fact]
    public async Task A_merge_brings_its_side_commits()
    {
        using var sandbox = new Sandbox();
        var (_, local) = Setup(sandbox);
        Sandbox.Run(local, "checkout", "--quiet", "-b", "side");
        sandbox.Write(local, "side.txt", "1\n");
        sandbox.Commit(local, "side 1");
        sandbox.Write(local, "side.txt", "2\n");
        sandbox.Commit(local, "side 2");
        Sandbox.Run(local, "checkout", "--quiet", "main");
        sandbox.Write(local, "main.txt", "m\n");
        sandbox.Commit(local, "main");
        Sandbox.Run(local, "merge", "--quiet", "--no-edit", "side");
        using var core = await TestEnvironment.CoreAsync();
        var result = await ReadAsync(core, local);
        Assert.Equal(Expected(local), result.Ids);
        Assert.Equal(4, result.Ids.Count); // merge, main, side 2, side 1
    }

    [Fact]
    public async Task No_upstream_detached_and_unborn_are_empty()
    {
        using var sandbox = new Sandbox();
        using var core = await TestEnvironment.CoreAsync();
        var unborn = sandbox.Init("unborn");
        Assert.Equal(GitUnpushedCommits.None, await ReadAsync(core, unborn));
        sandbox.Write(unborn, "a.txt", "a\n");
        sandbox.Commit(unborn);
        Assert.Equal(GitUnpushedCommits.None, await ReadAsync(core, unborn)); // no upstream
        Sandbox.Run(unborn, "remote", "add", "origin", "https://example.invalid/never-fetched.git");
        Sandbox.Run(unborn, "config", "branch.main.remote", "origin");
        Sandbox.Run(unborn, "config", "branch.main.merge", "refs/heads/main");
        Assert.Equal(GitUnpushedCommits.None, await ReadAsync(core, unborn)); // upstream ref missing
        var (_, local) = Setup(sandbox);
        Sandbox.Run(local, "checkout", "--quiet", "--detach");
        Assert.Equal(GitUnpushedCommits.None, await ReadAsync(core, local));
    }

    [Fact]
    public async Task A_diverged_branch_lists_only_its_own_commits()
    {
        using var sandbox = new Sandbox();
        var (remote, local) = Setup(sandbox);
        var other = sandbox.Path("other");
        Sandbox.Run(sandbox.Root, "clone", "--quiet", remote, other);
        for (var index = 0; index < 3; index++)
        {
            sandbox.Write(other, "other.txt", $"{index}\n");
            sandbox.Commit(other, $"remote {index}");
        }
        Sandbox.Run(other, "push", "--quiet", "origin", "main");
        for (var index = 0; index < 2; index++)
        {
            sandbox.Write(local, "local.txt", $"{index}\n");
            sandbox.Commit(local, $"local {index}");
        }
        Sandbox.Run(local, "fetch", "--quiet");
        using var core = await TestEnvironment.CoreAsync();
        var location = await core.OpenAsync(local);
        var status = await core.GetStatusAsync(location);
        Assert.Equal((2, 3), (status.Ahead, status.Behind));
        var result = await core.ListUnpushedCommitsAsync(location);
        Assert.Equal(Expected(local), result.Ids);
        Assert.Equal(2, result.Ids.Count);
    }

    [Fact]
    public async Task More_commits_than_the_cap_are_truncated_like_max_count_and_cached_until_refs_move()
    {
        using var sandbox = new Sandbox();
        var (_, local) = Setup(sandbox);
        for (var index = 0; index < 25; index++)
        {
            sandbox.Write(local, "a.txt", $"{index}\n");
            sandbox.Commit(local, $"local {index}");
        }
        using var core = await TestEnvironment.CoreAsync();
        var result = await ReadAsync(core, local, limit: 10);
        Assert.True(result.Truncated);
        Assert.Equal(Expected(local, 10), result.Ids);
        Assert.Same(result, await ReadAsync(core, local, limit: 10)); // unchanged: no process
        Assert.Equal(25, (await ReadAsync(core, local, limit: 25)).Ids.Count);
        Assert.False((await ReadAsync(core, local, limit: 25)).Truncated);

        sandbox.Write(local, "a.txt", "one more\n");
        sandbox.Commit(local, "one more");
        var after = await ReadAsync(core, local, limit: 25);
        Assert.True(after.Truncated);
        Assert.Equal(Expected(local, 25), after.Ids);
        Sandbox.Run(local, "push", "--quiet");
        Assert.Empty((await ReadAsync(core, local, limit: 25)).Ids);
    }
}
