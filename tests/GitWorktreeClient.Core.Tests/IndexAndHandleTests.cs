namespace GitWorktreeClient.Core.Tests;

public sealed class IndexFileTests
{
    [Theory]
    [InlineData(2)]
    [InlineData(3)]
    [InlineData(4)]
    public void Entries_match_ls_files_for_every_index_version(int version)
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        for (var index = 0; index < 300; index++)
            sandbox.Write(repo, $"dir{index % 7}/sub {index % 3}/file-{index:D4}.txt", $"{index}\n");
        sandbox.Write(repo, "Ünïcødé/ファイル.txt", "u\n");
        sandbox.Write(repo, "a-very-long-directory-name-to-exercise-prefix-compression/and-a-long-file-name.txt", "l\n");
        sandbox.Commit(repo);
        Sandbox.Run(repo, "update-index", "--chmod=+x", "dir0/sub 0/file-0000.txt");
        if (version >= 3)
        {
            sandbox.Write(repo, "intent.txt", "i\n");
            Sandbox.Run(repo, "add", "--intent-to-add", "intent.txt");
            Sandbox.Run(repo, "update-index", "--skip-worktree", "dir1/sub 1/file-0001.txt");
        }
        Sandbox.Run(repo, "update-index", "--index-version", version.ToString());

        var parsed = GitIndexFile.Read(Path.Combine(repo, ".git", "index"));
        Assert.NotNull(parsed);
        Assert.Equal(version, parsed.Version);
        var expected = Sandbox.Run(repo, "ls-files", "--stage", "-z").Split('\0', StringSplitOptions.RemoveEmptyEntries);
        Assert.Equal(expected, parsed.Entries.Select(entry =>
            $"{Convert.ToString(entry.Mode, 8)} {entry.ObjectId} {entry.Stage}\t{entry.Path}").ToArray());
        if (version >= 3)
        {
            Assert.True(parsed.Entries.Single(entry => entry.Path == "intent.txt").IntentToAdd);
            Assert.True(parsed.Entries.Single(entry => entry.Path == "dir1/sub 1/file-0001.txt").SkipWorktree);
        }
        Assert.Equal("dir0/sub 0/file-0000.txt", parsed.Find("dir0/sub 0/file-0000.txt")!.Value.Path);
        Assert.True(parsed.Find("dir0/sub 0/file-0000.txt")!.Value.IsExecutable);
        Assert.Null(parsed.Find("dir0/missing.txt"));
        Assert.Equal(parsed.Count, GitIndexFile.ReadHeader(Path.Combine(repo, ".git", "index"))!.Value.Count);
    }

    [Fact]
    public void Conflict_stages_are_reported_and_have_no_stage_zero_entry()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "c.txt", "base\n");
        sandbox.Commit(repo);
        Sandbox.Run(repo, "checkout", "--quiet", "-b", "other");
        sandbox.Write(repo, "c.txt", "other\n");
        sandbox.Commit(repo);
        Sandbox.Run(repo, "checkout", "--quiet", "main");
        sandbox.Write(repo, "c.txt", "main\n");
        sandbox.Commit(repo);
        Assert.Throws<InvalidOperationException>(() => Sandbox.Run(repo, "merge", "--quiet", "other"));
        var parsed = GitIndexFile.Read(Path.Combine(repo, ".git", "index"))!;
        Assert.Equal([1, 2, 3], parsed.Entries.Where(entry => entry.Path == "c.txt").Select(entry => entry.Stage));
        Assert.Null(parsed.Find("c.txt"));
    }
}

/// <summary>A reused libgit2 handle must see every change the Git command line makes.</summary>
public sealed class HandleReuseTests
{
    private static string Describe(RepositoryStatus status) =>
        $"{status.Head}|{status.Branch}|{status.Upstream}|{status.Ahead}|{status.Behind}\n" + string.Join("\n", status.Changes);

    [Fact]
    public async Task Changes_made_by_git_are_visible_to_a_reused_handle()
    {
        using var sandbox = new Sandbox();
        var remote = sandbox.Path("remote.git");
        Sandbox.Run(sandbox.Root, "init", "--quiet", "--bare", "--initial-branch=main", remote);
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "1\n");
        sandbox.Write(repo, "b.txt", "b\n");
        sandbox.Commit(repo, "one");
        Sandbox.Run(repo, "remote", "add", "origin", remote);
        Sandbox.Run(repo, "push", "--quiet", "-u", "origin", "main");

        using var core = await TestEnvironment.CoreAsync(options =>
        {
            options.Status = ReadRoute.Native;
            options.CommitFiles = ReadRoute.Native;
        });
        var location = await core.OpenAsync(repo);

        async Task Same(string step)
        {
            var native = core.TryReadWorkspaceStatus(location, CancellationToken.None);
            Assert.True(native != null, $"native status answered after: {step}");
            Assert.Equal(Describe(await core.GetStatusAsync(location)), Describe(native!));
            var tip = Sandbox.Run(repo, "rev-parse", "HEAD").Trim();
            await using var history = core.OpenHistory(location, tip, 5);
            var page = await history.ReadPageAsync(0);
            Assert.Equal(tip, page.Items[0].Id);
            var log = Sandbox.Run(repo, "log", "-5", "--format=%H").Split('\n', StringSplitOptions.RemoveEmptyEntries);
            Assert.Equal(log, page.Items.Select(commit => commit.Id).ToArray());
        }

        await Same("open");
        var opened = core.NativeHandlesOpened;

        sandbox.Write(repo, "a.txt", "2\n");
        sandbox.Commit(repo, "new commit");
        await Same("new commit");

        sandbox.Write(repo, "b.txt", "staged\n");
        Sandbox.Run(repo, "add", "b.txt");
        await Same("index change");

        Sandbox.Run(repo, "update-ref", "refs/remotes/origin/main", "HEAD");
        await Same("ref update");
        Sandbox.Run(repo, "branch", "feature");
        Sandbox.Run(repo, "pack-refs", "--all");
        Sandbox.Run(repo, "update-ref", "refs/remotes/origin/main", "HEAD~1");
        await Same("packed refs");
        Assert.Equal(opened, core.NativeHandlesOpened); // the same handle served every read so far

        Sandbox.Run(repo, "config", "status.showUntrackedFiles", "all");
        Sandbox.Run(repo, "config", "core.autocrlf", "true");
        sandbox.Write(repo, "c.txt", "crlf\r\n");
        await Same("config change");
        Assert.True(core.NativeHandlesOpened > opened, "a configuration change reopens the handle");

        Sandbox.Run(repo, "gc", "--quiet", "--prune=now");
        sandbox.Write(repo, "d.txt", "after repack\n");
        sandbox.Commit(repo, "after gc");
        await Same("repack");
    }
}
