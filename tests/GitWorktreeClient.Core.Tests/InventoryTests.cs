namespace GitWorktreeClient.Core.Tests;

/// <summary>The in-process inventory must equal the three Git commands; the stamp must notice every change.</summary>
public sealed class InventoryTests
{
    private static string Describe(IReadOnlyList<BranchReference> branches, IReadOnlyList<Worktree> worktrees, IReadOnlyList<string> remotes) =>
        string.Join("\n", branches) + "\n--\n" + string.Join("\n", worktrees) + "\n--\n" + string.Join("\n", remotes);

    private static async Task AssertInventoryAsync(GitRepository core, RepositoryLocation location, bool expectNative = true)
    {
        var branches = await core.ListBranchesAsync(location);
        var worktrees = await core.ListWorktreesAsync(location);
        var remotes = await core.ListRemotesAsync(location);
        var expected = Describe(branches, worktrees, remotes);
        var native = core.TryReadInventory(location, core.ReadRepositoryStamp(location), CancellationToken.None);
        if (expectNative)
            Assert.NotNull(native);
        if (native != null)
            Assert.Equal(expected, Describe(native.Branches, native.Worktrees, native.Remotes));
        var inventory = await core.ReadInventoryAsync(location);
        Assert.Equal(expected, Describe(inventory.Branches, inventory.Worktrees, inventory.Remotes));
    }

    [Fact]
    public async Task Branches_worktrees_and_remotes_match_git()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "a\n");
        sandbox.Commit(repo);
        foreach (var name in new[] { "zeta", "Alpha", "feature/one", "feature/two/deep", "ünïcødé", "a-b", "a.b", "a_b" })
            Sandbox.Run(repo, "branch", name);
        Sandbox.Run(repo, "pack-refs", "--all");
        Sandbox.Run(repo, "branch", "loose-after-pack");
        Sandbox.Run(repo, "remote", "add", "zeta", "https://example.invalid/z.git");
        Sandbox.Run(repo, "remote", "add", "alpha", "https://example.invalid/a.git");
        Sandbox.Run(repo, "config", "remote.Mid.fetch", "+refs/heads/*:refs/remotes/Mid/*");
        Sandbox.Run(repo, "config", "remote.pushDefault", "zeta");
        Sandbox.Run(repo, "update-ref", "refs/remotes/alpha/main", "HEAD");

        Sandbox.Run(repo, "worktree", "add", "--quiet", sandbox.Path("wt b"), "zeta");
        Sandbox.Run(repo, "worktree", "add", "--quiet", sandbox.Path("Wt-a"), "feature/one");
        Sandbox.Run(repo, "worktree", "add", "--quiet", "--detach", sandbox.Path("wt-detached"), "HEAD");
        Sandbox.Run(repo, "worktree", "add", "--quiet", sandbox.Path("wt-locked"), "a-b");
        Sandbox.Run(repo, "worktree", "lock", "--reason", "on a removable drive", sandbox.Path("wt-locked"));
        Sandbox.Run(repo, "worktree", "add", "--quiet", sandbox.Path("wt-locked-plain"), "a.b");
        Sandbox.Run(repo, "worktree", "lock", sandbox.Path("wt-locked-plain"));
        Sandbox.Run(repo, "worktree", "add", "--quiet", sandbox.Path("wt-gone"), "a_b");
        Sandbox.TryDelete(sandbox.Path("wt-gone"));
        Sandbox.Run(repo, "worktree", "add", "--quiet", "-b", "unborn-later", sandbox.Path("wt-new-branch"));

        using var core = await TestEnvironment.CoreAsync();
        var location = await core.OpenAsync(repo);
        await AssertInventoryAsync(core, location);
        await AssertInventoryAsync(core, await core.OpenAsync(sandbox.Path("wt b")));
    }

    [Fact]
    public async Task A_bare_repository_with_worktrees_matches_git()
    {
        using var sandbox = new Sandbox();
        var source = sandbox.Init("source");
        sandbox.Write(source, "a.txt", "a\n");
        sandbox.Commit(source);
        Sandbox.Run(source, "branch", "other");
        var bare = sandbox.Path("bare.git");
        Sandbox.Run(sandbox.Root, "clone", "--quiet", "--bare", source, bare);
        Sandbox.Run(bare, "worktree", "add", "--quiet", sandbox.Path("checkout"), "other");
        using var core = await TestEnvironment.CoreAsync();
        await AssertInventoryAsync(core, await core.OpenAsync(bare));
        await AssertInventoryAsync(core, await core.OpenAsync(sandbox.Path("checkout")));
    }

    [Fact]
    public async Task Stamp_notices_each_kind_of_change_and_inventory_is_reused_otherwise()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "a\n");
        sandbox.Commit(repo);
        using var core = await TestEnvironment.CoreAsync();
        var location = await core.OpenAsync(repo);
        var first = await core.ReadInventoryAsync(location);

        GitRepositoryChanges Step(Action change)
        {
            var before = core.ReadRepositoryStamp(location);
            change();
            return core.ReadRepositoryStamp(location).CompareTo(before);
        }

        Assert.Equal(GitRepositoryChanges.None, Step(() => { }));
        Assert.Equal(GitRepositoryChanges.None, Step(() => sandbox.Write(repo, "a.txt", "edited\n")));
        Assert.True(Step(() => Sandbox.Run(repo, "add", "a.txt")).HasFlag(GitRepositoryChanges.Index));
        var commit = Step(() => Sandbox.Run(repo, "commit", "--quiet", "-m", "c"));
        Assert.True(commit.HasFlag(GitRepositoryChanges.References) && commit.HasFlag(GitRepositoryChanges.Index));
        Assert.True(Step(() => Sandbox.Run(repo, "branch", "new")).HasFlag(GitRepositoryChanges.References));
        Assert.True(Step(() => Sandbox.Run(repo, "pack-refs", "--all")).HasFlag(GitRepositoryChanges.References));
        Assert.True(Step(() => Sandbox.Run(repo, "remote", "add", "origin", "https://example.invalid/o.git")).HasFlag(GitRepositoryChanges.Configuration));
        Assert.True(Step(() => Sandbox.Run(repo, "worktree", "add", "--quiet", sandbox.Path("linked"), "new")).HasFlag(GitRepositoryChanges.Worktrees));
        Assert.True(Step(() => Sandbox.Run(repo, "worktree", "lock", sandbox.Path("linked"))).HasFlag(GitRepositoryChanges.Worktrees));
        Assert.True(Step(() => Sandbox.Run(repo, "checkout", "--quiet", "--detach")).HasFlag(GitRepositoryChanges.Head));
        Assert.True(Step(() => File.WriteAllText(Path.Combine(repo, ".git", "FETCH_HEAD"), "x\n")).HasFlag(GitRepositoryChanges.FetchHead));
        var linkedHead = Step(() => Sandbox.Run(sandbox.Path("linked"), "commit", "--quiet", "--allow-empty", "-m", "in linked"));
        Assert.True(linkedHead.HasFlag(GitRepositoryChanges.References));

        var current = await core.ReadInventoryAsync(location);
        Assert.NotSame(first, current);
        var again = await core.ReadInventoryAsync(location, current);
        Assert.Equal(current.Branches, again.Branches);
        Assert.Same(current.Branches, again.Branches); // reused without reading
        Sandbox.Run(repo, "branch", "one-more");
        Assert.Contains((await core.ReadInventoryAsync(location, again)).Branches, branch => branch.Name == "one-more");
    }
}
