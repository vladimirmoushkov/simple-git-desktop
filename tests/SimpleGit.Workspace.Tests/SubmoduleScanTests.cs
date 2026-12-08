using SimpleGit.Core;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Workspace.Tests;

/// <summary>
/// Submodules in Changes: the status leaves their content out; "changed inside" arrives afterwards from one read per
/// submodule, kept while the submodule's stamp and the watcher say nothing changed, and read again by F5.
/// </summary>
public sealed class SubmoduleScanTests : IAsyncLifetime
{
    private readonly string _root = TestGit.NewRoot();
    private readonly FakeWatcher _watcher = new();
    private string _super = "";
    private ChangesHarness _harness = null!;

    public async ValueTask InitializeAsync()
    {
        _super = TestGit.NewRepository(_root, "super", ("README.md", "super\n"));
        // Repositories made in place and added as gitlinks with a .gitmodules entry (what `git submodule add` leaves,
        // without its clone).
        var gitmodules = "";
        foreach (var name in new[] { "lib-a", "lib-b", "lib-c" })
        {
            TestGit.NewRepository(Path.Combine(_super, "libs"), name, ("src/one.txt", $"{name}\n"));
            gitmodules += $"[submodule \"libs/{name}\"]\n\tpath = libs/{name}\n\turl = ../{name}.git\n";
        }
        TestGit.Write(_super, ".gitmodules", gitmodules);
        TestGit.Run(_super, "add", "-A");
        TestGit.Run(_super, "commit", "-q", "-m", "Add the libraries");
        TestGit.Write(_super, "libs/lib-a/src/one.txt", "edited inside\n");
        TestGit.Write(_super, "libs/lib-c/src/two.txt", "committed inside\n");
        TestGit.Run(Path.Combine(_super, "libs", "lib-c"), "add", "-A");
        TestGit.Run(Path.Combine(_super, "libs", "lib-c"), "commit", "-q", "-m", "Move lib-c");
        _harness = await ChangesHarness.OpenAsync(_super, Path.Combine(_root, "settings.json"), watcher: _watcher);
        await SettledAsync();
    }

    public async ValueTask DisposeAsync()
    {
        await _harness.DisposeAsync();
        TestGit.Delete(_root);
    }

    private WorkspaceController Workspace => _harness.Shell.Workspace;

    private async Task SettledAsync()
    {
        await _harness.WhenIdleAsync();
        await _harness.WaitAsync(() => !Workspace.Submodules.IsBusy, 60_000);
    }

    private Task<(string Path, bool ChangedInside, string Letter)[]> RowsAsync() =>
        _harness.Get(() => _harness.Changes.Unstaged.Select(item => (item.Path, item.ChangedInside, item.Letter)).ToArray());

    [Fact]
    public async Task The_caption_arrives_after_the_status_and_matches_gits_recursive_answer()
    {
        var status = await _harness.Get(() => Workspace.Session!.Status);
        Assert.False(status.SubmoduleContent);
        Assert.DoesNotContain(status.Changes, change => change.Path == "libs/lib-a");

        var rows = await RowsAsync();
        Assert.Contains(("libs/lib-a", true, "M"), rows);
        Assert.Contains(("libs/lib-c", false, "M"), rows);
        Assert.DoesNotContain(rows, row => row.Path == "libs/lib-b");

        // The same rows as Git's own recursive status, in its order.
        var recursive = TestGit.Status(_super).Select(entry => entry.Path).ToArray();
        Assert.Equal(recursive, rows.Select(row => row.Path).ToArray());
        var item = await _harness.Get(() => _harness.Changes.Unstaged.Single(row => row.Path == "libs/lib-a"));
        Assert.Contains(FileItem.ChangedInsideCaption, item.AccessibleName);
        Assert.Contains(FileItem.ChangedInsideTooltip, item.Tooltip);
    }

    [Fact]
    public async Task An_activation_reads_only_the_submodule_the_watcher_saw_change()
    {
        await _harness.WaitAsync(() => Workspace.Watch.IsWatching(Workspace.Session!.Location));
        // The first activation reads once more (the open's read had no baseline); then only what changed.
        _watcher.Raise(Path.Combine(_super, "README.md"));
        await _harness.Do(Workspace.RefreshIfChanged);
        await SettledAsync();
        var reads = await _harness.Get(() => Workspace.Submodules.ReadsStarted);

        TestGit.Write(_super, "libs/lib-b/untracked.txt", "new inside\n");
        _watcher.Raise(Path.Combine(_super, "libs", "lib-b", "untracked.txt"));
        var generation = await _harness.Get(() => Workspace.Generation);
        await _harness.Do(Workspace.RefreshIfChanged);
        try
        {
            await _harness.WaitAsync(() => Workspace.Submodules.ChangedInside.Contains("libs/lib-b"), 60_000);
        }
        catch (TimeoutException)
        {
            var state = await _harness.Get(() => $"generation {generation} -> {Workspace.Generation}, skipped {Workspace.RefreshesSkipped}, " +
                $"reads {reads} -> {Workspace.Submodules.ReadsStarted}, location {Workspace.Session!.Location}, " +
                $"under lib-b {Workspace.Watch.SequenceUnder(Path.Combine(Workspace.Session!.CheckoutPath, "libs", "lib-b"))}, " +
                $"watched [{string.Join(", ", _watcher.Watched)}], raised under {_super}");
            Assert.Fail(state);
        }
        await SettledAsync();
        Assert.Equal(reads + 1, await _harness.Get(() => Workspace.Submodules.ReadsStarted));
        Assert.Contains(("libs/lib-b", true, "M"), await RowsAsync());
    }

    [Fact]
    public async Task F5_reads_every_submodule_again()
    {
        var reads = await _harness.Get(() => Workspace.Submodules.ReadsStarted);
        await _harness.RefreshAsync();
        await SettledAsync();
        var after = await _harness.Get(() => Workspace.Submodules.ReadsStarted);
        Assert.True(after == reads + 3, $"reads {reads} -> {after}");
    }

    [Fact]
    public async Task Cleaning_a_submodule_removes_its_row_after_the_next_read()
    {
        TestGit.Run(Path.Combine(_super, "libs", "lib-a"), "checkout", "--", ".");
        _watcher.Raise(Path.Combine(_super, "libs", "lib-a", "src", "one.txt"));
        await _harness.RefreshAsync();
        await SettledAsync();
        Assert.DoesNotContain(await RowsAsync(), row => row.Path == "libs/lib-a");
    }
}

/// <summary>Merging known submodule answers into the status lists (no Git).</summary>
public sealed class SubmoduleListTests
{
    [Fact]
    public void A_submodule_with_changes_inside_is_placed_in_path_order_before_untracked_files()
    {
        Change Tracked(string path, bool submodule = false) => new(path, null, '.', 'M', false, false, submodule);
        var changes = new[]
        {
            Tracked("a.txt"), Tracked("libs/c", submodule: true), Tracked("z.txt"),
            new Change("new.txt", null, '?', '?', true, false)
        };
        var merged = ChangesWorkflow.WithChangedInside(changes, new HashSet<string>(StringComparer.Ordinal) { "libs/b", "libs/c", "zz" });
        Assert.Equal(["a.txt", "libs/b", "libs/c", "z.txt", "zz", "new.txt"], merged.Select(change => change.Path));
        Assert.All(merged.Where(change => change.Path is "libs/b" or "libs/c" or "zz"), change => Assert.True(change.ChangedInside));
        Assert.False(merged.Single(change => change.Path == "a.txt").ChangedInside);
    }

    [Fact]
    public void A_staged_submodule_commit_with_changes_inside_also_shows_unstaged()
    {
        var staged = new Change("libs/a", null, 'M', '.', false, false, IsSubmodule: true);
        var merged = ChangesWorkflow.WithChangedInside([staged], new HashSet<string>(StringComparer.Ordinal) { "libs/a" });
        Assert.Equal(new Change("libs/a", null, 'M', 'M', false, false, true, true), Assert.Single(merged));
    }
}
