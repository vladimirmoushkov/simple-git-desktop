namespace GitWorktreeClient.Core.Tests;

/// <summary>Stash list, push, apply (with the --index fallback and conflicts), drop and a stash's files, against Git.</summary>
public sealed class StashTests
{
    private static async Task<(GitRepository Core, RepositoryLocation Location)> OpenAsync(string repo)
    {
        var core = await TestEnvironment.CoreAsync();
        return (core, await core.OpenAsync(repo));
    }

    private static string Status(string repo) => Sandbox.Run(repo, "status", "--porcelain=v1", "--untracked-files=all");

    [Theory]
    [InlineData("On main: Fix the login form", "main", "Fix the login form", false)]
    [InlineData("WIP on feature/x: 1a2b3c4 Add the table", "feature/x", "1a2b3c4 Add the table", true)]
    [InlineData("On (no branch): Try the parser", null, "Try the parser", false)]
    [InlineData("WIP on (no branch): 1a2b3c4 Base", null, "1a2b3c4 Base", true)]
    [InlineData("On main: Note: with a colon", "main", "Note: with a colon", false)]
    [InlineData("stored by a script", null, "stored by a script", false)]
    public void Stash_subjects_name_the_branch_and_the_message(string subject, string? branch, string message, bool automatic)
    {
        Assert.Equal((branch, message, automatic), GitRepository.ParseStashSubject(subject));
    }

    [Fact]
    public async Task Stashes_list_newest_first_with_branch_message_and_time()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "a\n");
        var baseCommit = sandbox.Commit(repo, "Base commit");
        var (core, location) = await OpenAsync(repo);
        using var _ = core;
        Assert.Empty(await core.ListStashesAsync(location));

        sandbox.Write(repo, "a.txt", "a\nb\n");
        var first = await core.StashAsync(location, "Fix the login form");
        Assert.True(first.Created);
        Sandbox.Run(repo, "switch", "--quiet", "-c", "feature/x");
        sandbox.Write(repo, "a.txt", "a\nc\n");
        sandbox.Write(repo, "new.txt", "new\n");
        var before = DateTimeOffset.UtcNow.AddMinutes(-1);
        var second = await core.StashAsync(location, null);
        Assert.True(second.Created);

        var stashes = await core.ListStashesAsync(location);
        Assert.Equal(2, stashes.Count);
        var newest = stashes[0];
        Assert.Equal((0, "stash@{0}", second.Id), (newest.Index, newest.Name, newest.Id));
        Assert.Equal(("feature/x", true), (newest.Branch, newest.IsWorkInProgress));
        Assert.Equal($"{baseCommit[..7]} Base commit", newest.Message);
        Assert.Equal(baseCommit, newest.BaseId);
        Assert.NotNull(newest.UntrackedId); // the untracked file went with it (--include-untracked)
        Assert.InRange(newest.Created, before, DateTimeOffset.UtcNow.AddMinutes(1));
        var older = stashes[1];
        Assert.Equal((1, "stash@{1}", first.Id, "main", "Fix the login form", false), (older.Index, older.Name, older.Id, older.Branch, older.Message,
            older.IsWorkInProgress));
        // Git 2.46 records an empty untracked-files commit for --include-untracked even when there were none.
        Assert.Equal([("a.txt", 'M', false)], (await core.StashChangesAsync(location, older)).Select(file => (file.Path, file.Code, file.IsUntracked)));
        Assert.Equal([("a.txt", 'M', false), ("new.txt", 'A', true)],
            (await core.StashChangesAsync(location, newest)).Select(file => (file.Path, file.Code, file.IsUntracked)));
        Assert.Equal(Sandbox.Run(repo, "rev-parse", "stash@{1}").Trim(), older.Id);
        Assert.Equal("", Status(repo));
    }

    [Fact]
    public async Task Nothing_to_stash_is_a_result_not_an_error()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "a\n");
        sandbox.Commit(repo);
        var (core, location) = await OpenAsync(repo);
        using var _ = core;
        var result = await core.StashAsync(location, "Nothing here");
        Assert.False(result.Created);
        Assert.Null(result.Id);
        Assert.Empty(await core.ListStashesAsync(location));
    }

    [Fact]
    public async Task An_untracked_only_stash_lists_its_files_as_added_and_compares_them()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "a\n");
        sandbox.Commit(repo);
        sandbox.Write(repo, "notes/todo.txt", "write the tests\n");
        sandbox.Write(repo, "scratch.txt", "scratch\n");
        var (core, location) = await OpenAsync(repo);
        using var _ = core;

        Assert.True((await core.StashAsync(location, "Only new files", includeUntracked: true)).Created);
        Assert.Equal("", Status(repo));
        var stash = (await core.ListStashesAsync(location)).Single();
        Assert.NotNull(stash.UntrackedId);
        var files = await core.StashChangesAsync(location, stash);
        Assert.Equal([("notes/todo.txt", 'A', true), ("scratch.txt", 'A', true)],
            files.Select(file => (file.Path, file.Code, file.IsUntracked)).OrderBy(file => file.Path, StringComparer.Ordinal));

        var request = GitRepository.StashDiffRequest(location, stash, files.First(file => file.Path == "notes/todo.txt"));
        var lines = new List<PatchLine>();
        await foreach (var line in core.ReadDiffLinesAsync(request))
            lines.Add(line);
        Assert.Contains(lines, line => line is { Kind: PatchLineKind.Added, Text: "+write the tests" });
        Assert.Null(await core.ReadDiffSideAsync(request, old: true));
        Assert.Equal("write the tests\n", await core.ReadDiffSideAsync(request, old: false));
    }

    [Fact]
    public async Task Stash_files_combine_tracked_changes_and_untracked_files_and_compare_against_the_base()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "src/app.cs", "class App\n{\n}\n");
        sandbox.Write(repo, "old.txt", "old\n");
        sandbox.Commit(repo);
        sandbox.Write(repo, "src/app.cs", "class App\n{\n    int x;\n}\n");
        File.Delete(Path.Combine(repo, "old.txt"));
        sandbox.Write(repo, "added.txt", "added\n");
        var (core, location) = await OpenAsync(repo);
        using var _ = core;
        Assert.True((await core.StashAsync(location, "Mixed")).Created);
        var stash = (await core.ListStashesAsync(location)).Single();

        var files = await core.StashChangesAsync(location, stash);
        Assert.Equal([("old.txt", 'D', false), ("src/app.cs", 'M', false), ("added.txt", 'A', true)],
            files.Select(file => (file.Path, file.Code, file.IsUntracked)));
        var request = GitRepository.StashDiffRequest(location, stash, files.First(file => file.Path == "src/app.cs"));
        Assert.Equal((DiffKind.Commit, stash.Id, stash.BaseId), (request.Kind, request.Commit, request.Parent));
        Assert.Equal("class App\n{\n}\n", await core.ReadDiffSideAsync(request, old: true));
        Assert.Equal("class App\n{\n    int x;\n}\n", await core.ReadDiffSideAsync(request, old: false));
    }

    [Fact]
    public async Task Apply_restores_staged_and_unstaged_changes_and_keeps_the_stash()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "staged.txt", "1\n");
        sandbox.Write(repo, "loose.txt", "1\n");
        sandbox.Commit(repo);
        sandbox.Write(repo, "staged.txt", "2\n");
        Sandbox.Run(repo, "add", "staged.txt");
        sandbox.Write(repo, "loose.txt", "2\n");
        var (core, location) = await OpenAsync(repo);
        using var _ = core;
        Assert.True((await core.StashAsync(location, "Half staged")).Created);
        var stash = (await core.ListStashesAsync(location)).Single();

        var result = await core.ApplyStashAsync(location, stash, drop: false);
        Assert.Equal((true, false, false), (result.IndexRestored, result.HasConflicts, result.Dropped));
        Assert.Equal("M  staged.txt\n M loose.txt\n", string.Concat(Status(repo).Split('\n', StringSplitOptions.RemoveEmptyEntries)
            .OrderByDescending(line => line, StringComparer.Ordinal).Select(line => line + "\n")));
        Assert.Single(await core.ListStashesAsync(location));
    }

    [Fact]
    public async Task Apply_without_the_staged_state_when_Git_cannot_restore_the_index()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "f.txt", "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n");
        sandbox.Commit(repo);
        // Staged: line 1; unstaged on top: line 9.
        sandbox.Write(repo, "f.txt", "ONE\n2\n3\n4\n5\n6\n7\n8\n9\n10\n");
        Sandbox.Run(repo, "add", "f.txt");
        sandbox.Write(repo, "f.txt", "ONE\n2\n3\n4\n5\n6\n7\n8\nNINE\n10\n");
        var (core, location) = await OpenAsync(repo);
        using var _ = core;
        Assert.True((await core.StashAsync(location, "Staged line one")).Created);
        // Line 4 changes in HEAD: the staged patch's context no longer matches, a three-way merge still applies cleanly.
        sandbox.Write(repo, "f.txt", "1\n2\n3\nFOUR\n5\n6\n7\n8\n9\n10\n");
        sandbox.Commit(repo, "Change line four");
        var stash = (await core.ListStashesAsync(location)).Single();

        var result = await core.ApplyStashAsync(location, stash, drop: true);
        Assert.Equal((false, false, true), (result.IndexRestored, result.HasConflicts, result.Dropped));
        Assert.Equal("ONE\n2\n3\nFOUR\n5\n6\n7\n8\nNINE\n10\n", File.ReadAllText(Path.Combine(repo, "f.txt")).ReplaceLineEndings("\n"));
        Assert.Equal(" M f.txt\n", Status(repo));
        Assert.Empty(await core.ListStashesAsync(location));
    }

    [Fact]
    public async Task A_conflict_is_reported_with_its_paths_and_keeps_the_stash()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "f.txt", "1\n2\n3\n");
        sandbox.Write(repo, "g.txt", "g\n");
        sandbox.Commit(repo);
        sandbox.Write(repo, "f.txt", "1\nTWO from the stash\n3\n");
        sandbox.Write(repo, "g.txt", "g\ng2\n");
        var (core, location) = await OpenAsync(repo);
        using var _ = core;
        Assert.True((await core.StashAsync(location, "Conflicting")).Created);
        sandbox.Write(repo, "f.txt", "1\nTWO from HEAD\n3\n");
        sandbox.Commit(repo, "Change line two");
        var stash = (await core.ListStashesAsync(location)).Single();

        var result = await core.ApplyStashAsync(location, stash, drop: true);
        Assert.Equal(["f.txt"], result.Conflicts);
        Assert.False(result.Dropped);
        Assert.Contains("UU f.txt", Status(repo));
        Assert.Equal(stash.Id, (await core.ListStashesAsync(location)).Single().Id);

        // A second apply over the unmerged files is refused before Git runs.
        var refused = await Assert.ThrowsAsync<GitException>(() => core.ApplyStashAsync(location, stash, drop: false));
        Assert.Contains("Resolve the conflicts", refused.Message);
    }

    [Fact]
    public async Task Local_changes_in_the_way_are_an_error_and_change_nothing()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "g.txt", "g\n");
        sandbox.Commit(repo);
        sandbox.Write(repo, "g.txt", "g\nstashed\n");
        var (core, location) = await OpenAsync(repo);
        using var _ = core;
        Assert.True((await core.StashAsync(location, "Edit g")).Created);
        sandbox.Write(repo, "g.txt", "g\nlocal\n");
        var stash = (await core.ListStashesAsync(location)).Single();

        var error = await Assert.ThrowsAsync<GitException>(() => core.ApplyStashAsync(location, stash, drop: true));
        Assert.Contains("would be overwritten", error.Message);
        Assert.Equal("g\nlocal\n", File.ReadAllText(Path.Combine(repo, "g.txt")).ReplaceLineEndings("\n"));
        Assert.Single(await core.ListStashesAsync(location));
    }

    [Fact]
    public async Task A_changed_stash_list_is_refused_by_commit_id()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "a\n");
        sandbox.Commit(repo);
        var (core, location) = await OpenAsync(repo);
        using var _ = core;
        sandbox.Write(repo, "a.txt", "first\n");
        await core.StashAsync(location, "First");
        var seen = (await core.ListStashesAsync(location)).Single();
        // Another stash is made elsewhere (a terminal, another worktree): stash@{0} is now a different commit.
        sandbox.Write(repo, "a.txt", "second\n");
        Sandbox.Run(repo, "stash", "push", "--quiet", "-m", "Second");

        var apply = await Assert.ThrowsAsync<GitException>(() => core.ApplyStashAsync(location, seen, drop: false));
        Assert.Equal(GitRepository.StashListChanged, apply.Message);
        var drop = await Assert.ThrowsAsync<GitException>(() => core.DropStashAsync(location, seen));
        Assert.Equal(GitRepository.StashListChanged, drop.Message);
        Assert.Equal("", Status(repo));
        Assert.Equal(2, (await core.ListStashesAsync(location)).Count);

        // The re-read entry (now stash@{1}) applies and drops.
        var again = (await core.ListStashesAsync(location)).Single(stash => stash.Id == seen.Id);
        Assert.Equal(1, again.Index);
        var result = await core.ApplyStashAsync(location, again, drop: true);
        Assert.True(result.Dropped);
        Assert.Equal("first\n", File.ReadAllText(Path.Combine(repo, "a.txt")).ReplaceLineEndings("\n"));
        Assert.Equal("Second", (await core.ListStashesAsync(location)).Single().Message);
    }

    [Fact]
    public async Task Drop_removes_only_that_stash()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "a\n");
        sandbox.Commit(repo);
        var (core, location) = await OpenAsync(repo);
        using var _ = core;
        foreach (var name in new[] { "One", "Two", "Three" })
        {
            sandbox.Write(repo, "a.txt", name + "\n");
            await core.StashAsync(location, name);
        }
        var stashes = await core.ListStashesAsync(location);
        await core.DropStashAsync(location, stashes[1]);
        Assert.Equal(["Three", "One"], (await core.ListStashesAsync(location)).Select(stash => stash.Message));
    }

    [Fact]
    public async Task A_detached_HEAD_stash_has_no_branch()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "a\n");
        sandbox.Commit(repo);
        Sandbox.Run(repo, "switch", "--quiet", "--detach");
        var (core, location) = await OpenAsync(repo);
        using var _ = core;
        sandbox.Write(repo, "a.txt", "detached\n");
        Assert.True((await core.StashAsync(location, null)).Created);
        sandbox.Write(repo, "a.txt", "detached again\n");
        Assert.True((await core.StashAsync(location, "On a detached HEAD")).Created);

        var stashes = await core.ListStashesAsync(location);
        Assert.Equal([(null, "On a detached HEAD", false), (null, stashes[1].Message, true)],
            stashes.Select(stash => (stash.Branch, stash.Message, stash.IsWorkInProgress)));
        var result = await core.ApplyStashAsync(location, stashes[0], drop: true);
        Assert.True(result.Dropped);
        Assert.Equal("detached again\n", File.ReadAllText(Path.Combine(repo, "a.txt")).ReplaceLineEndings("\n"));
    }

    [Fact]
    public async Task Stashes_are_shared_by_every_worktree_and_the_stamp_follows_them()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "a\n");
        sandbox.Commit(repo);
        var linked = sandbox.Path("linked");
        Sandbox.Run(repo, "worktree", "add", "--quiet", "-b", "feature/linked", linked);
        var core = await TestEnvironment.CoreAsync();
        using var _ = core;
        var main = await core.OpenAsync(repo);
        var other = await core.OpenAsync(linked);
        var stamp = core.ReadStashStamp(main);
        Assert.Equal(stamp, core.ReadStashStamp(other));

        sandbox.Write(linked, "a.txt", "from the linked worktree\n");
        Assert.True((await core.StashAsync(other, "Linked work")).Created);
        Assert.NotEqual(stamp, core.ReadStashStamp(main));
        Assert.Equal(core.ReadStashStamp(main), core.ReadStashStamp(other));
        var seen = (await core.ListStashesAsync(main)).Single();
        Assert.Equal(("feature/linked", "Linked work"), (seen.Branch, seen.Message));

        // Applied in the main checkout.
        var result = await core.ApplyStashAsync(main, seen, drop: false);
        Assert.False(result.HasConflicts);
        Assert.Equal("from the linked worktree\n", File.ReadAllText(Path.Combine(repo, "a.txt")).ReplaceLineEndings("\n"));
    }

    [Fact]
    public async Task A_bare_repository_has_no_stash_list()
    {
        using var sandbox = new Sandbox();
        var bare = sandbox.Path("bare.git");
        Sandbox.Run(sandbox.Root, "init", "--quiet", "--bare", bare);
        var (core, location) = await OpenAsync(bare);
        using var _ = core;
        Assert.True(location.IsBare);
        Assert.Empty(await core.ListStashesAsync(location));
        await Assert.ThrowsAsync<GitException>(() => core.StashAsync(location, "nothing"));
    }
}
