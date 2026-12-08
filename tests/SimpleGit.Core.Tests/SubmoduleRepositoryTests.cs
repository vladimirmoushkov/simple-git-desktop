namespace SimpleGit.Core.Tests;

/// <summary>
/// Submodules as sub-repositories: the list from files (recorded commit, initialized or not, HEAD and branch), what
/// <c>.gitmodules</c> declares, the commits between the recorded and the checked-out commit, the count of changes inside,
/// the superproject of a submodule checkout, and the writes (initialize, check out the recorded or the latest commit,
/// sync the URL), each compared with what Git itself reports.
/// </summary>
public sealed class SubmoduleRepositoryTests
{
    /// <summary>
    /// A superproject with three submodules cloned by <c>git submodule add</c> from local repositories (their Git
    /// directories under <c>.git/modules</c>): <c>libs/web</c>, <c>libs/api</c> and <c>tools/lint</c>; <c>tools/lint</c> is
    /// deinitialized afterwards. Each upstream has two commits on main.
    /// </summary>
    private static (string Super, string Upstreams) Superproject(Sandbox sandbox)
    {
        var upstreams = sandbox.Path("upstreams");
        foreach (var name in new[] { "web", "api", "lint" })
        {
            var upstream = sandbox.Init(Path.Combine("upstreams", name));
            sandbox.Write(upstream, "README.md", $"{name}\n");
            sandbox.Commit(upstream, $"Start {name}");
            sandbox.Write(upstream, "src/one.txt", $"{name} one\n");
            sandbox.Commit(upstream, $"Add one to {name}");
        }
        var super = sandbox.Init("super");
        sandbox.Write(super, "README.md", "super\n");
        sandbox.Commit(super, "Start");
        foreach (var (name, path) in new[] { ("web", "libs/web"), ("api", "libs/api"), ("lint", "tools/lint") })
            Sandbox.Run(super, "-c", "protocol.file.allow=always", "submodule", "add", "--quiet", Path.Combine(upstreams, name), path);
        sandbox.Commit(super, "Add the submodules");
        Sandbox.Run(super, "submodule", "deinit", "--quiet", "--", "tools/lint");
        return (super, upstreams);
    }

    /// <summary>A Core instance whose Git may clone from local paths (a private global file, as the self-checks run it).</summary>
    private static async Task<GitRepository> CoreAsync(Sandbox sandbox)
    {
        var global = sandbox.Write(sandbox.Root, "private.gitconfig",
            "[user]\n\tname = Core Tests\n\temail = core-tests@example.invalid\n[init]\n\tdefaultBranch = main\n" +
            "[advice]\n\tdetachedHead = false\n[protocol \"file\"]\n\tallow = always\n");
        var core = new GitRepository(TestEnvironment.Git,
            new Dictionary<string, string> { ["GIT_CONFIG_GLOBAL"] = global, ["GIT_CONFIG_NOSYSTEM"] = "1" });
        core.ReadOptions.Status = ReadRoute.Command;
        await core.ConfirmLocationsAsync();
        return core;
    }

    private static string Head(string directory) => Sandbox.Run(directory, "rev-parse", "HEAD").Trim();

    [Fact]
    public async Task The_list_comes_from_files_and_matches_git()
    {
        using var sandbox = new Sandbox();
        var (super, _) = Superproject(sandbox);
        var web = Path.Combine(super, "libs", "web");
        Sandbox.Run(web, "switch", "--quiet", "-c", "feature");
        sandbox.Write(web, "src/two.txt", "two\n");
        var moved = sandbox.Commit(web, "Two");
        // packed-refs only: the branch is read from packed-refs.
        Sandbox.Run(Path.Combine(super, "libs", "api"), "pack-refs", "--all");

        using var core = await CoreAsync(sandbox);
        var location = await core.OpenAsync(super);
        var list = core.ListSubmodules(location)!;
        Assert.Equal(["libs/api", "libs/web", "tools/lint"], list.Select(entry => entry.Path));

        var recorded = Sandbox.Run(super, "ls-files", "--stage", "--", "libs/web", "libs/api", "tools/lint").Split('\n',
                StringSplitOptions.RemoveEmptyEntries)
            .Select(line => line.Split(' ', '\t')).ToDictionary(fields => fields[3], fields => fields[1]);
        foreach (var entry in list)
            Assert.Equal(recorded[entry.Path], entry.Recorded);

        var api = list.Single(entry => entry.Path == "libs/api");
        Assert.True(api.IsInitialized);
        Assert.Equal(Head(Path.Combine(super, "libs", "api")), api.Head);
        Assert.Equal("main", api.Branch); // `git submodule add` leaves the clone on its branch
        Assert.Equal(api.Recorded, api.Head);

        var webEntry = list.Single(entry => entry.Path == "libs/web");
        Assert.Equal(moved, webEntry.Head);
        Assert.Equal("feature", webEntry.Branch);
        Assert.NotEqual(webEntry.Recorded, webEntry.Head);

        var lint = list.Single(entry => entry.Path == "tools/lint");
        Assert.False(lint.IsInitialized);
        Assert.Null(lint.Head);
        Assert.Null(lint.Checkout);

        // The initialized ones are what the "changed inside" scan reads.
        Assert.Equal(["libs/api", "libs/web"], core.ListSubmoduleCheckouts(location)!.Select(item => item.Path).Order(StringComparer.Ordinal));
    }

    [Fact]
    public async Task A_branch_in_packed_refs_is_read_from_there()
    {
        using var sandbox = new Sandbox();
        var (super, _) = Superproject(sandbox);
        var api = Path.Combine(super, "libs", "api");
        Sandbox.Run(api, "switch", "--quiet", "-c", "packed");
        Sandbox.Run(api, "pack-refs", "--all");
        using var core = await CoreAsync(sandbox);
        var entry = core.ListSubmodules(await core.OpenAsync(super))!.Single(item => item.Path == "libs/api");
        Assert.Equal("packed", entry.Branch);
        Assert.Equal(Head(api), entry.Head);
    }

    [Fact]
    public async Task The_status_says_which_submodule_change_can_be_staged()
    {
        using var sandbox = new Sandbox();
        var (super, _) = Superproject(sandbox);
        var web = Path.Combine(super, "libs", "web");
        sandbox.Write(web, "src/two.txt", "two\n");
        var moved = sandbox.Commit(web, "Two");
        sandbox.Write(Path.Combine(super, "libs", "api"), "src/one.txt", "edited inside\n");

        using var core = await CoreAsync(sandbox);
        var location = await core.OpenAsync(super);
        // Git's recursive status: web moved (stageable), api only changed inside (nothing to stage).
        var recursive = await core.GetStatusAsync(location);
        var webChange = recursive.Changes.Single(change => change.Path == "libs/web");
        var apiChange = recursive.Changes.Single(change => change.Path == "libs/api");
        Assert.True(webChange is { IsSubmodule: true, CommitMoved: true, CanStage: true });
        Assert.Equal(moved, Sandbox.Run(web, "rev-parse", "HEAD").Trim());
        Assert.Equal(Sandbox.Run(super, "rev-parse", "HEAD:libs/web").Trim(), webChange.HeadObject);
        Assert.Equal(webChange.HeadObject, webChange.IndexObject);
        Assert.True(apiChange is { IsSubmodule: true, ChangedInside: true, CommitMoved: false, CanStage: false });

        // Staged, the new commit is in the index and the unstaged side is clean.
        Sandbox.Run(super, "add", "--", "libs/web");
        var staged = (await core.ReadWorkspaceStatusAsync(location)).Changes.Single(change => change.Path == "libs/web");
        Assert.Equal('M', staged.IndexCode);
        Assert.Equal('.', staged.WorktreeCode);
        Assert.Equal(moved, staged.IndexObject);
        // A plain file is always stageable.
        Assert.True(new Change("a.txt", null, '.', 'M', false, false).CanStage);
    }

    [Fact]
    public async Task Compare_counts_and_lists_the_commits_between_recorded_and_checked_out()
    {
        using var sandbox = new Sandbox();
        var (super, _) = Superproject(sandbox);
        var web = Path.Combine(super, "libs", "web");
        var recorded = Head(web);
        var added = new List<string>();
        for (var index = 1; index <= 3; index++)
        {
            sandbox.Write(web, $"src/new{index}.txt", $"{index}\n");
            added.Add(sandbox.Commit(web, $"New {index}"));
        }
        using var core = await CoreAsync(sandbox);

        var ahead = await core.CompareSubmoduleCommitsAsync(web, recorded, added[^1], limit: 2);
        Assert.True(ahead.IsComparable);
        Assert.Equal((3, 0), (ahead.Ahead, ahead.Behind));
        Assert.Equal([added[2], added[1]], ahead.AheadCommits.Select(commit => commit.Id));
        Assert.Equal("Add one to web", ahead.From!.Subject);
        Assert.Equal("New 3", ahead.To!.Subject);
        // The new commits were made in the submodule and never pushed: no remote-tracking branch has them.
        Assert.False(ahead.ToOnRemote);

        var back = await core.CompareSubmoduleCommitsAsync(web, added[^1], recorded, limit: 10);
        Assert.Equal((0, 3), (back.Ahead, back.Behind));
        Assert.Equal(3, back.BehindCommits.Count);
        // Nothing of its own: whether a remote has it is not asked (the recorded commit's history holds it).
        Assert.Null(back.ToOnRemote);

        // The same commit: its subject, no distance, one process.
        var same = await core.CompareSubmoduleCommitsAsync(web, recorded, recorded, limit: 10);
        Assert.True(same.IsComparable);
        Assert.Equal((0, 0), (same.Ahead, same.Behind));
        Assert.Equal("Add one to web", same.To!.Subject);
        Assert.Same(same.From, same.To);

        // A commit others can fetch: the recorded one checked out on top of an upstream commit.
        Sandbox.Run(web, "fetch", "--quiet", "origin");
        var pushed = await core.CompareSubmoduleCommitsAsync(web, Sandbox.Run(web, "rev-parse", "origin/main~1").Trim(), recorded, limit: 10);
        Assert.Equal((1, 0), (pushed.Ahead, pushed.Behind));
        Assert.True(pushed.ToOnRemote);

        var expected = Sandbox.Run(web, "rev-list", "--left-right", "--count", $"{recorded}...{added[^1]}").Trim().Split('\t');
        Assert.Equal(expected[0], ahead.Behind.ToString(System.Globalization.CultureInfo.InvariantCulture));
        Assert.Equal(expected[1], ahead.Ahead.ToString(System.Globalization.CultureInfo.InvariantCulture));
    }

    [Fact]
    public async Task Compare_names_a_commit_the_submodule_does_not_have()
    {
        using var sandbox = new Sandbox();
        var (super, _) = Superproject(sandbox);
        var web = Path.Combine(super, "libs", "web");
        var head = Head(web);
        const string unknown = "0123456789abcdef0123456789abcdef01234567";
        using var core = await CoreAsync(sandbox);
        var result = await core.CompareSubmoduleCommitsAsync(web, unknown, head, limit: 5);
        Assert.False(result.IsComparable);
        Assert.True(result.FromMissing);
        Assert.False(result.ToMissing);
        Assert.Null(result.From);
        Assert.Equal(head, result.To!.Id);
    }

    [Fact]
    public async Task Changes_inside_are_counted_up_to_the_limit()
    {
        using var sandbox = new Sandbox();
        var (super, _) = Superproject(sandbox);
        var api = Path.Combine(super, "libs", "api");
        sandbox.Write(api, "src/one.txt", "edited\n");
        sandbox.Write(api, "notes.txt", "new\n");
        sandbox.Write(api, "build/a.txt", "a\n");
        sandbox.Write(api, "build/b.txt", "b\n");
        using var core = await CoreAsync(sandbox);
        var checkout = core.ListSubmodules(await core.OpenAsync(super))!.Single(entry => entry.Path == "libs/api").Checkout!;
        // Each entry git status lists (the modified file, the untracked file, the untracked folder).
        // With the configuration Core's Git has (the private file, no system file: line endings decide what is modified).
        var git = Sandbox.RunWith(new Dictionary<string, string>
                {
                    ["GIT_CONFIG_GLOBAL"] = Path.Combine(sandbox.Root, "private.gitconfig"), ["GIT_CONFIG_NOSYSTEM"] = "1"
                }, api, "status", "--porcelain=v2", "-z", "--no-renames")
            .Split('\0', StringSplitOptions.RemoveEmptyEntries).Length;
        Assert.True(git >= 3);
        Assert.Equal(git, await core.CountChangesInsideAsync(checkout, limit: 100));
        Assert.Equal(2, await core.CountChangesInsideAsync(checkout, limit: 2));
        Assert.True(await core.HasChangesInsideAsync(checkout));
    }

    [Fact]
    public async Task Declarations_come_from_gitmodules()
    {
        using var sandbox = new Sandbox();
        var (super, _) = Superproject(sandbox);
        Sandbox.Run(super, "config", "--file", ".gitmodules", "submodule.libs/web.branch", "main");
        using var core = await CoreAsync(sandbox);
        var declarations = await core.ReadSubmoduleDeclarationsAsync(await core.OpenAsync(super));
        Assert.Equal(["libs/web", "libs/api", "tools/lint"], declarations.Select(item => item.Path));
        var web = declarations.Single(item => item.Path == "libs/web");
        Assert.Equal("libs/web", web.Name);
        Assert.Equal("main", web.Branch);
        Assert.EndsWith("web", web.Url!, StringComparison.Ordinal);
        Assert.Null(declarations.Single(item => item.Path == "libs/api").Branch);

        // A name may hold dots; the key is after the last one.
        var parsed = GitRepository.ParseDeclarations("submodule.v1.2.path\nlib\0submodule.v1.2.url\nhttps://example.com/lib.git\0");
        Assert.Equal(new SubmoduleDeclaration("v1.2", "lib", "https://example.com/lib.git", null), parsed.Single());
    }

    [Fact]
    public async Task A_submodule_checkout_names_its_superproject()
    {
        using var sandbox = new Sandbox();
        var (super, _) = Superproject(sandbox);
        using var core = await CoreAsync(sandbox);
        var link = core.FindSuperproject(Path.Combine(super, "libs", "web"));
        Assert.NotNull(link);
        Assert.True(PathsEqual(super, link.Worktree));
        Assert.Equal("libs/web", link.Path);
        Assert.Equal("super", link.Name);
        // Git agrees.
        Assert.True(PathsEqual(super, Sandbox.Run(Path.Combine(super, "libs", "web"), "rev-parse", "--show-superproject-working-tree").Trim()));

        Assert.Null(core.FindSuperproject(super));
        // A folder inside the superproject that is not a submodule, and a repository nested without being a submodule.
        Directory.CreateDirectory(Path.Combine(super, "docs"));
        Assert.Null(core.FindSuperproject(Path.Combine(super, "docs")));
        var nested = Path.Combine(super, "scratch");
        Directory.CreateDirectory(nested);
        Sandbox.Run(nested, "init", "--quiet");
        Assert.Null(core.FindSuperproject(nested));
    }

    private static bool PathsEqual(string left, string right) =>
        string.Equals(Path.TrimEndingDirectorySeparator(Path.GetFullPath(left)), Path.TrimEndingDirectorySeparator(Path.GetFullPath(right)),
            OperatingSystem.IsWindows() ? StringComparison.OrdinalIgnoreCase : StringComparison.Ordinal);

    [Fact]
    public async Task Initialize_clones_and_checks_out_the_recorded_commit()
    {
        using var sandbox = new Sandbox();
        var (super, _) = Superproject(sandbox);
        using var core = await CoreAsync(sandbox);
        var location = await core.OpenAsync(super);
        var progress = new List<GitProgress>();
        await core.InitializeSubmodulesAsync(location, ["tools/lint"], new Progress(progress), CancellationToken.None);

        var lint = core.ListSubmodules(location)!.Single(entry => entry.Path == "tools/lint");
        Assert.True(lint.IsInitialized);
        Assert.Equal(lint.Recorded, lint.Head);
        Assert.Equal(lint.Recorded, Head(Path.Combine(super, "tools", "lint")));
        Assert.Contains("submodule.tools/lint.url", Sandbox.Run(super, "config", "--name-only", "--get-regexp", "^submodule\\."), StringComparison.Ordinal);
        Assert.Empty((await core.ReadWorkspaceStatusAsync(location)).Changes);
    }

    [Fact]
    public async Task Check_out_recorded_and_latest_move_the_submodule_as_git_does()
    {
        using var sandbox = new Sandbox();
        var (super, upstreams) = Superproject(sandbox);
        var web = Path.Combine(super, "libs", "web");
        var recorded = Head(web);
        // A local commit in the submodule moves it away from the recorded commit.
        sandbox.Write(web, "local.txt", "local\n");
        sandbox.Commit(web, "Local");
        // The upstream moves on.
        var upstream = Path.Combine(upstreams, "web");
        sandbox.Write(upstream, "src/three.txt", "three\n");
        var latest = sandbox.Commit(upstream, "Three upstream");

        using var core = await CoreAsync(sandbox);
        var location = await core.OpenAsync(super);
        await core.CheckOutRecordedSubmodulesAsync(location, ["libs/web"], null, CancellationToken.None);
        Assert.Equal(recorded, Head(web));
        Assert.Empty((await core.ReadWorkspaceStatusAsync(location)).Changes);

        await core.CheckOutLatestSubmoduleAsync(location, "libs/web", null, CancellationToken.None);
        Assert.Equal(latest, Head(web));
        var moved = (await core.ReadWorkspaceStatusAsync(location)).Changes.Single();
        Assert.True(moved is { Path: "libs/web", IsSubmodule: true, CommitMoved: true, WorktreeCode: 'M' });

        // Every initialized submodule back to its recorded commit (an empty list means all of them).
        await core.CheckOutRecordedSubmodulesAsync(location, [], null, CancellationToken.None);
        Assert.Equal(recorded, Head(web));
        Assert.False(core.ListSubmodules(location)!.Single(entry => entry.Path == "tools/lint").IsInitialized);
    }

    [Fact]
    public async Task Sync_copies_the_url_from_gitmodules()
    {
        using var sandbox = new Sandbox();
        var (super, upstreams) = Superproject(sandbox);
        var moved = Path.Combine(upstreams, "web-moved");
        Directory.Move(Path.Combine(upstreams, "web"), moved);
        Sandbox.Run(super, "config", "--file", ".gitmodules", "submodule.libs/web.url", moved);
        using var core = await CoreAsync(sandbox);
        var location = await core.OpenAsync(super);
        await core.SyncSubmoduleUrlAsync(location, "libs/web");
        Assert.Equal(moved, Sandbox.Run(super, "config", "submodule.libs/web.url").Trim());
        Assert.Equal(moved, Sandbox.Run(Path.Combine(super, "libs", "web"), "config", "remote.origin.url").Trim());
    }

    [Fact]
    public async Task Add_and_remove_leave_what_git_leaves()
    {
        using var sandbox = new Sandbox();
        var (super, upstreams) = Superproject(sandbox);
        var extra = sandbox.Init(Path.Combine("upstreams", "extra"));
        sandbox.Write(extra, "README.md", "extra\n");
        var tip = sandbox.Commit(extra, "Start extra");
        Sandbox.Run(extra, "branch", "stable");
        using var core = await CoreAsync(sandbox);
        var location = await core.OpenAsync(super);

        await core.AddSubmoduleAsync(location, extra, "libs\\extra", "stable", null, CancellationToken.None);
        Assert.Equal(tip, Head(Path.Combine(super, "libs", "extra")));
        Assert.EndsWith("extra", Sandbox.Run(super, "config", "--file", ".gitmodules", "submodule.libs/extra.url").Trim(), StringComparison.Ordinal);
        Assert.Equal("stable", Sandbox.Run(super, "config", "--file", ".gitmodules", "submodule.libs/extra.branch").Trim());
        Assert.Equal([".gitmodules", "libs/extra"], Sandbox.Run(super, "diff", "--cached", "--name-only").Split('\n', StringSplitOptions.RemoveEmptyEntries).Order(StringComparer.Ordinal));
        Assert.Contains(core.ListSubmodules(location)!, entry => entry is { Path: "libs/extra", IsInitialized: true });

        await core.RemoveSubmoduleAsync(location, "libs/web");
        Assert.False(Directory.Exists(Path.Combine(super, "libs", "web")) && Directory.EnumerateFileSystemEntries(Path.Combine(super, "libs", "web")).Any());
        Assert.Equal("", Sandbox.Run(super, "ls-files", "--", "libs/web").Trim());
        Assert.DoesNotContain("libs/web", Sandbox.Run(super, "show", ":.gitmodules"), StringComparison.Ordinal);
        Assert.DoesNotContain(core.ListSubmodules(location)!, entry => entry.Path == "libs/web");
        // Git keeps the submodule's own repository, so its commits are not lost.
        Assert.True(Directory.Exists(Path.Combine(super, ".git", "modules", "libs", "web")));

        await Assert.ThrowsAsync<ArgumentException>(() => core.AddSubmoduleAsync(location, extra, "../outside", null, null, CancellationToken.None));
        Assert.Throws<ArgumentException>(() => GitRepository.SubmodulePath("C:/elsewhere"));
        Assert.Equal("libs/a", GitRepository.SubmodulePath(" /libs\\a/ "));
        _ = upstreams;
    }

    [Fact]
    public async Task Unreferenced_commits_are_counted_only_for_a_detached_checkout()
    {
        using var sandbox = new Sandbox();
        var (super, _) = Superproject(sandbox);
        var web = Path.Combine(super, "libs", "web");
        Sandbox.Run(web, "checkout", "--quiet", "--detach");
        sandbox.Write(web, "loose.txt", "loose\n");
        sandbox.Commit(web, "On no branch");
        using var core = await CoreAsync(sandbox);
        var location = await core.OpenAsync(super);
        var detached = core.ListSubmodules(location)!.Single(entry => entry.Path == "libs/web");
        Assert.Null(detached.Branch);
        Assert.Equal(1, await core.CountUnreferencedCommitsAsync(detached));
        Sandbox.Run(web, "switch", "--quiet", "-c", "keep");
        var onBranch = core.ListSubmodules(location)!.Single(entry => entry.Path == "libs/web");
        Assert.Equal(0, await core.CountUnreferencedCommitsAsync(onBranch));
    }

    private sealed class Progress(List<GitProgress> reports) : IProgress<GitProgress>
    {
        public void Report(GitProgress value)
        {
            lock (reports)
                reports.Add(value);
        }
    }
}
