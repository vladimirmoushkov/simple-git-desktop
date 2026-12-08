namespace SimpleGit.Core.Tests;

/// <summary>
/// The workspace status leaves the submodules' content out (no status inside each submodule) and
/// <see cref="GitRepository.HasChangesInsideAsync"/> reads it per submodule. Together they must give Git's recursive answer.
/// </summary>
public sealed class SubmoduleStatusTests
{
    /// <summary>A superproject with three initialized submodules (lib-a, lib-b, lib-c) and one that is not (lib-d).</summary>
    private static string Superproject(Sandbox sandbox)
    {
        var super = sandbox.Init("super");
        sandbox.Write(super, "README.md", "super\n");
        var gitmodules = new System.Text.StringBuilder();
        // Repositories made in place and added as gitlinks with a .gitmodules entry: what `git submodule add` leaves, without
        // its clone (many processes each on a loaded machine).
        foreach (var name in new[] { "lib-a", "lib-b", "lib-c", "lib-d" })
        {
            var library = Path.Combine(super, "libs", name);
            Directory.CreateDirectory(library);
            Sandbox.Run(library, "init", "--quiet", "--initial-branch=main");
            sandbox.Write(library, "src/one.txt", $"{name} one\n");
            sandbox.Write(library, "src/two.txt", $"{name} two\n");
            sandbox.Commit(library, $"Import {name}");
            gitmodules.Append($"[submodule \"libs/{name}\"]\n\tpath = libs/{name}\n\turl = ../{name}.git\n");
        }
        sandbox.Write(super, ".gitmodules", gitmodules.ToString());
        sandbox.Commit(super, "Add the libraries");
        // lib-d is not initialized: its folder is empty, as after `git submodule deinit`.
        Sandbox.TryDelete(Path.Combine(super, "libs", "lib-d"));
        Directory.CreateDirectory(Path.Combine(super, "libs", "lib-d"));
        return super;
    }

    private static async Task<GitRepository> CommandCoreAsync() =>
        await TestEnvironment.CoreAsync(options => options.Status = ReadRoute.Command);

    [Fact]
    public async Task Dirt_inside_a_submodule_is_read_separately_and_together_matches_git()
    {
        using var sandbox = new Sandbox();
        var super = Superproject(sandbox);
        sandbox.Write(super, "libs/lib-a/src/one.txt", "edited inside\n");          // modified content
        sandbox.Write(super, "libs/lib-b/untracked.txt", "new inside\n");            // untracked content
        sandbox.Write(super, "libs/lib-c/extra.txt", "committed inside\n");          // the recorded commit moves
        sandbox.Commit(Path.Combine(super, "libs", "lib-c"), "Move lib-c");
        sandbox.Write(super, "README.md", "super edited\n");

        using var core = await CommandCoreAsync();
        var location = await core.OpenAsync(super);
        var recursive = await core.GetStatusAsync(location);
        var workspace = await core.ReadWorkspaceStatusAsync(location);

        Assert.True(recursive.SubmoduleContent);
        Assert.False(workspace.SubmoduleContent);
        Assert.Contains(recursive.Changes, change => change is { Path: "libs/lib-a", IsSubmodule: true, ChangedInside: true, WorktreeCode: 'M' });
        Assert.Contains(recursive.Changes, change => change is { Path: "libs/lib-b", IsSubmodule: true, ChangedInside: true, WorktreeCode: 'M' });
        // Without the content: only the submodule whose commit moved, and the superproject's own file.
        Assert.Equal(["README.md", "libs/lib-c"], workspace.Changes.Select(change => change.Path).Order(StringComparer.Ordinal));
        Assert.Contains(workspace.Changes, change => change is { Path: "libs/lib-c", IsSubmodule: true, ChangedInside: false, WorktreeCode: 'M' });

        var submodules = core.ListSubmoduleCheckouts(location)!;
        Assert.Equal(["libs/lib-a", "libs/lib-b", "libs/lib-c"], submodules.Select(submodule => submodule.Path));
        var inside = new List<string>();
        foreach (var submodule in submodules)
            if (await core.HasChangesInsideAsync(submodule))
                inside.Add(submodule.Path);
        Assert.Equal(["libs/lib-a", "libs/lib-b"], inside);

        // The recursive answer is the workspace answer plus the submodules with changes inside.
        var expected = recursive.Changes.Select(change => (change.Path, change.IndexCode, change.WorktreeCode, change.ChangedInside));
        var actual = workspace.Changes.Select(change => (change.Path, change.IndexCode, change.WorktreeCode, change.ChangedInside))
            .Concat(inside.Select(path => (Path: path, IndexCode: '.', WorktreeCode: 'M', ChangedInside: true)));
        Assert.Equal(expected.Order(), actual.Order());
    }

    [Fact]
    public async Task A_clean_submodule_has_no_changes_inside_and_its_stamp_follows_commits_not_edits()
    {
        using var sandbox = new Sandbox();
        var super = Superproject(sandbox);
        using var core = await CommandCoreAsync();
        var location = await core.OpenAsync(super);
        var before = core.ListSubmoduleCheckouts(location)!.Single(submodule => submodule.Path == "libs/lib-a");
        Assert.False(await core.HasChangesInsideAsync(before));

        sandbox.Write(super, "libs/lib-a/src/one.txt", "edited\n");
        var edited = core.ListSubmoduleCheckouts(location)!.Single(submodule => submodule.Path == "libs/lib-a");
        Assert.Equal(before.Stamp, edited.Stamp); // working files are the watcher's business
        Assert.True(await core.HasChangesInsideAsync(edited));

        sandbox.Commit(Path.Combine(super, "libs", "lib-a"), "Commit inside");
        var committed = core.ListSubmoduleCheckouts(location)!.Single(submodule => submodule.Path == "libs/lib-a");
        Assert.NotEqual(before.Stamp, committed.Stamp);
        Assert.False(await core.HasChangesInsideAsync(committed));
    }

    [Theory]
    [InlineData(".gitmodules")]
    [InlineData("config")]
    public async Task An_ignore_rule_reads_gits_own_answer(string where)
    {
        using var sandbox = new Sandbox();
        var super = Superproject(sandbox);
        if (where == ".gitmodules")
            Sandbox.Run(super, "config", "--file", ".gitmodules", "submodule.libs/lib-a.ignore", "all");
        else
            Sandbox.Run(super, "config", "diff.ignoreSubmodules", "untracked");
        sandbox.Write(super, "libs/lib-a/src/one.txt", "edited inside\n");
        sandbox.Write(super, "libs/lib-b/untracked.txt", "new inside\n");

        using var core = await CommandCoreAsync();
        var location = await core.OpenAsync(super);
        var workspace = await core.ReadWorkspaceStatusAsync(location);
        var git = await core.GetStatusAsync(location);
        Assert.True(workspace.SubmoduleContent);
        Assert.Equal(git.Changes, workspace.Changes);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task A_private_global_configuration_is_the_one_checked_for_ignore_rules(bool ignoreRule)
    {
        using var sandbox = new Sandbox();
        var super = Superproject(sandbox);
        sandbox.Write(super, "libs/lib-a/src/one.txt", "edited inside\n");
        var global = sandbox.Write(sandbox.Root, "private.gitconfig",
            "[user]\n\tname = Core Tests\n\temail = core-tests@example.invalid\n" + (ignoreRule ? "[diff]\n\tignoreSubmodules = all\n" : ""));
        // As the self-checks run: a private global file, no system file. Git's own location report then names no system
        // file, so the variables alone must say which files Git reads.
        using var core = new GitRepository(TestEnvironment.Git,
            new Dictionary<string, string> { ["GIT_CONFIG_GLOBAL"] = global, ["GIT_CONFIG_NOSYSTEM"] = "1" });
        core.ReadOptions.Status = ReadRoute.Command;
        await core.ConfirmLocationsAsync();
        var location = await core.OpenAsync(super);
        var workspace = await core.ReadWorkspaceStatusAsync(location);
        Assert.Equal(ignoreRule, workspace.SubmoduleContent);
        Assert.Equal((await core.GetStatusAsync(location)).Changes.Any(change => change.Path == "libs/lib-a"),
            !ignoreRule);
    }

    [Fact]
    public async Task A_checkout_without_submodules_lists_none()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "a\n");
        sandbox.Commit(repo);
        using var core = await CommandCoreAsync();
        var location = await core.OpenAsync(repo);
        Assert.Empty(core.ListSubmoduleCheckouts(location)!);
        Assert.False((await core.ReadWorkspaceStatusAsync(location)).SubmoduleContent);
    }
}
