namespace GitWorktreeClient.Core.Tests;

/// <summary>The in-process status must equal <c>git status --porcelain=v2</c> whenever it answers.</summary>
public sealed class StatusEquivalenceTests
{
    private static string Describe(RepositoryStatus status) =>
        $"{status.Head}|{status.Branch}|{status.Upstream}|{status.Ahead}|{status.Behind}|{status.Operation}\n" +
        string.Join("\n", status.Changes.Select(change => change.ToString()));

    private static async Task<RepositoryStatus?> AssertEquivalentAsync(GitRepository core, string checkout)
    {
        var location = await core.OpenAsync(checkout);
        var native = core.TryReadWorkspaceStatus(location, CancellationToken.None);
        var git = await core.GetStatusAsync(location);
        if (native != null)
            Assert.Equal(Describe(git), Describe(native));
        // The public entry point must agree with Git whichever route it takes.
        Assert.Equal(Describe(git), Describe(await core.ReadWorkspaceStatusAsync(location)));
        return native;
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task Ordinary_changes_match_git(bool autocrlf)
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init(autocrlf: autocrlf);
        sandbox.Write(repo, "a.txt", "one\ntwo\n");
        sandbox.Write(repo, "crlf.txt", "one\r\ntwo\r\n");
        sandbox.Write(repo, "dir/nested/b.txt", "b\n");
        sandbox.Write(repo, "with space/c d.txt", "c\n");
        sandbox.Write(repo, "unicode/Ünïcødé ファイル.txt", "u\n");
        sandbox.Write(repo, "deleted.txt", "gone soon\n");
        sandbox.Write(repo, ".gitignore", "*.log\nbuild/\n");
        sandbox.Commit(repo, "base");

        sandbox.Write(repo, "a.txt", "one\ntwo\nthree\n");
        sandbox.Write(repo, "crlf.txt", "one\r\nTWO\r\n");
        File.Delete(Path.Combine(repo, "deleted.txt"));
        sandbox.Write(repo, "dir/nested/b.txt", "b staged\n");
        Sandbox.Run(repo, "add", "dir/nested/b.txt");
        sandbox.Write(repo, "dir/nested/b.txt", "b staged and modified\n");
        sandbox.Write(repo, "new/deep/untracked file.txt", "u\n");
        sandbox.Write(repo, "ignored.log", "ignored\n");
        sandbox.Write(repo, "build/out.bin", "ignored dir\n");
        sandbox.Write(repo, "staged-new.txt", "added\n");
        Sandbox.Run(repo, "add", "staged-new.txt");
        sandbox.Write(repo, "unicode/Ünïcødé ファイル.txt", "u2\n");

        using var core = await TestEnvironment.CoreAsync(options => options.Status = ReadRoute.Native);
        var native = await AssertEquivalentAsync(core, repo);
        Assert.NotNull(native); // the fast path really ran
    }

    [Fact]
    public async Task Upstream_tracking_and_detached_head_match_git()
    {
        using var sandbox = new Sandbox();
        var remote = sandbox.Path("remote.git");
        Sandbox.Run(sandbox.Root, "init", "--quiet", "--bare", "--initial-branch=main", remote);
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "1\n");
        sandbox.Commit(repo, "one");
        Sandbox.Run(repo, "remote", "add", "origin", remote);
        Sandbox.Run(repo, "push", "--quiet", "-u", "origin", "main");
        sandbox.Write(repo, "a.txt", "2\n");
        sandbox.Commit(repo, "two");
        sandbox.Write(repo, "a.txt", "3\n");
        sandbox.Commit(repo, "three");

        using var core = await TestEnvironment.CoreAsync(options => options.Status = ReadRoute.Native);
        Assert.NotNull(await AssertEquivalentAsync(core, repo)); // ahead 2

        Sandbox.Run(repo, "reset", "--quiet", "--hard", "HEAD~2");
        Sandbox.Run(repo, "fetch", "--quiet", "origin");
        await AssertEquivalentAsync(core, repo); // behind 0, ahead 0

        Sandbox.Run(repo, "checkout", "--quiet", "--detach", "HEAD");
        await AssertEquivalentAsync(core, repo);
    }

    [Fact]
    public async Task Declines_rather_than_differs_for_renames_attributes_and_new_index_formats()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "old name.txt", "same content for rename detection\nline two\nline three\n");
        sandbox.Write(repo, "sub/.gitattributes", "*.txt text eol=crlf\n");
        sandbox.Write(repo, "sub/x.txt", "x\n");
        sandbox.Commit(repo, "base");
        using var core = await TestEnvironment.CoreAsync(options => options.Status = ReadRoute.Native);

        Sandbox.Run(repo, "mv", "old name.txt", "new name.txt");
        await AssertEquivalentAsync(core, repo); // staged rename: native declines, Git pairs it
        Sandbox.Run(repo, "mv", "new name.txt", "old name.txt");

        sandbox.Write(repo, "sub/.gitattributes", "*.txt filter=custom\n");
        await AssertEquivalentAsync(core, repo);

        sandbox.Write(repo, "intent.txt", "intent\n");
        Sandbox.Run(repo, "add", "--intent-to-add", "intent.txt"); // index version 3
        Assert.Null(await AssertEquivalentAsync(core, repo));
    }

    [Fact]
    public async Task Linked_worktrees_use_git_because_libgit2_misses_their_repository_configuration()
    {
        using var sandbox = new Sandbox();
        var remote = sandbox.Path("remote.git");
        Sandbox.Run(sandbox.Root, "init", "--quiet", "--bare", "--initial-branch=main", remote);
        var repo = sandbox.Init(autocrlf: true);
        sandbox.Write(repo, "a.txt", "1\r\n");
        sandbox.Commit(repo, "one");
        Sandbox.Run(repo, "remote", "add", "origin", remote);
        Sandbox.Run(repo, "push", "--quiet", "origin", "main:feature");
        var linked = sandbox.Path("linked");
        Sandbox.Run(repo, "worktree", "add", "--quiet", "--track", "-b", "feature", linked, "origin/feature");
        sandbox.Write(linked, "a.txt", "2\r\n");
        sandbox.Commit(linked, "ahead");
        sandbox.Write(linked, "b.txt", "untracked\r\n");

        using var core = await TestEnvironment.CoreAsync(options => options.Status = ReadRoute.Native);
        var native = await AssertEquivalentAsync(core, linked);
        Assert.Null(native);
        var status = await core.ReadWorkspaceStatusAsync(await core.OpenAsync(linked));
        Assert.Equal(("origin/feature", 1), (status.Upstream, status.Ahead));
    }

    [Fact]
    public async Task Route_choice_follows_the_index_header()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        for (var index = 0; index < 50; index++)
            sandbox.Write(repo, $"f{index}.txt", $"{index}\n");
        sandbox.Commit(repo);
        using var core = await TestEnvironment.CoreAsync(options => options.NativeStatusEntryLimit = 10);
        var location = await core.OpenAsync(repo);
        var opened = core.NativeHandlesOpened;
        await core.ReadWorkspaceStatusAsync(location);
        Assert.Equal(opened, core.NativeHandlesOpened); // above the limit: no native work at all

        Assert.Equal(50, GitIndexFile.ReadHeader(Path.Combine(location.GitDirectory, "index"))!.Value.Count);
    }
}
