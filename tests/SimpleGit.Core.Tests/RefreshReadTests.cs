namespace SimpleGit.Core.Tests;

/// <summary>
/// Reads a refresh makes without a Git process: the stash list from the stash reflog (equal to <c>git stash list</c> on
/// both routes) and the configured author, kept while the configuration files and HEAD are unchanged.
/// </summary>
public sealed class RefreshReadTests
{
    private static string Describe(IEnumerable<StashEntry> entries) => string.Join("\n", entries.Select(entry =>
        $"{entry.Index}|{entry.Id}|{entry.Subject}|{entry.Message}|{entry.Branch}|{entry.IsWorkInProgress}|{entry.Created:O}|" +
        string.Join(' ', entry.Parents)));

    private static async Task<(string Native, string Command)> BothRoutesAsync(string repo)
    {
        using var native = await TestEnvironment.CoreAsync();
        using var command = await TestEnvironment.CoreAsync(options => options.Stash = ReadRoute.Command);
        var location = await native.OpenAsync(repo);
        Assert.NotNull(native.TryReadStashList(location, CancellationToken.None)); // the in-process route really answers
        return (Describe(await native.ListStashesAsync(location)), Describe(await command.ListStashesAsync(location)));
    }

    [Fact]
    public async Task The_stash_list_read_in_process_equals_gits()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "a\n");
        sandbox.Commit(repo, "Base commit");
        sandbox.Write(repo, "a.txt", "a\nb\n");
        Sandbox.Run(repo, "stash", "push", "--quiet", "-m", "Fix the login form");
        sandbox.Write(repo, "a.txt", "a\nc\n");
        sandbox.Write(repo, "new file.txt", "untracked\n");
        Sandbox.Run(repo, "stash", "push", "--quiet", "--include-untracked");
        Sandbox.Run(repo, "switch", "--quiet", "--detach");
        sandbox.Write(repo, "a.txt", "a\nd\n");
        Sandbox.Run(repo, "stash", "push", "--quiet", "-m", "Ünïcødé: ファイル and a colon");
        Sandbox.Run(repo, "switch", "--quiet", "-c", "feature/x");
        sandbox.Write(repo, "a.txt", "a\ne\n");
        Sandbox.Run(repo, "add", "a.txt");
        Sandbox.Run(repo, "stash", "push", "--quiet", "--staged", "-m", "Only staged");
        // Drop one in the middle: Git rewrites the reflog, refs/stash stays.
        Sandbox.Run(repo, "stash", "drop", "--quiet", "stash@{2}");

        var (native, command) = await BothRoutesAsync(repo);
        Assert.Equal(command, native);
        Assert.Equal(3, native.Split('\n').Length);
    }

    [Fact]
    public async Task Packed_references_and_an_empty_list_match_git()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "a\n");
        sandbox.Commit(repo, "Base commit");
        sandbox.Write(repo, "a.txt", "b\n");
        Sandbox.Run(repo, "stash", "push", "--quiet", "-m", "Packed");
        Sandbox.Run(repo, "pack-refs", "--all");
        var (native, command) = await BothRoutesAsync(repo);
        Assert.Equal(command, native);
        Assert.Contains("Packed", native);

        Sandbox.Run(repo, "stash", "clear");
        using var core = await TestEnvironment.CoreAsync();
        Assert.Empty(await core.ListStashesAsync(await core.OpenAsync(repo)));
    }

    [Fact]
    public async Task Replace_references_leave_the_stash_list_to_git()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "a\n");
        var first = sandbox.Commit(repo, "First");
        sandbox.Write(repo, "a.txt", "b\n");
        var second = sandbox.Commit(repo, "Second");
        Sandbox.Run(repo, "replace", second, first);
        sandbox.Write(repo, "a.txt", "c\n");
        Sandbox.Run(repo, "stash", "push", "--quiet");
        using var core = await TestEnvironment.CoreAsync();
        var location = await core.OpenAsync(repo);
        Assert.Null(core.TryReadStashList(location, CancellationToken.None));
        Assert.Single(await core.ListStashesAsync(location));
    }

    [Fact]
    public async Task The_configured_author_is_read_once_while_the_configuration_is_unchanged()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "a\n");
        sandbox.Commit(repo);
        Sandbox.Run(repo, "config", "user.name", "Robin Example");
        using var core = await TestEnvironment.CoreAsync();
        var location = await core.OpenAsync(repo);

        Assert.Equal("Robin Example", (await core.GetConfiguredAuthorAsync(location)).Identity.Name);
        var started = core.ProcessesStarted;
        Assert.Equal("Robin Example", (await core.GetConfiguredAuthorAsync(location)).Identity.Name);
        Assert.Equal(started, core.ProcessesStarted);

        Sandbox.Run(repo, "config", "user.name", "Sam Example");
        Assert.Equal("Sam Example", (await core.GetConfiguredAuthorAsync(location)).Identity.Name);
    }

    [Fact]
    public async Task An_onbranch_include_is_read_again_after_a_branch_switch()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "a\n");
        sandbox.Commit(repo);
        var included = sandbox.Write(sandbox.Root, "work.gitconfig", "[user]\n\tname = Work Example\n");
        Sandbox.Run(repo, "config", "includeIf.onbranch:work.path", included.Replace('\\', '/'));
        using var core = await TestEnvironment.CoreAsync();
        var location = await core.OpenAsync(repo);
        Assert.Equal("Core Tests", (await core.GetConfiguredAuthorAsync(location)).Identity.Name);
        Sandbox.Run(repo, "switch", "--quiet", "-c", "work");
        Assert.Equal("Work Example", (await core.GetConfiguredAuthorAsync(location)).Identity.Name);
    }
}
