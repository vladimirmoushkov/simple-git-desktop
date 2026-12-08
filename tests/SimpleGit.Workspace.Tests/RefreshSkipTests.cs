using SimpleGit.Core;
using SimpleGit.Workspace.Operations;
using SimpleGit.Workspace.Platform;
using SimpleGit.Workspace.Workflow;

namespace SimpleGit.Workspace.Tests;

/// <summary>A watcher the test drives: it records what is watched and raises the events the test chooses.</summary>
internal sealed class FakeWatcher : IFileWatcher
{
    private readonly List<(string Directory, Action<string?> Changed)> _watches = [];

    public Func<string, bool> Fails { get; set; } = _ => false;

    public IReadOnlyList<string> Watched
    {
        get { lock (_watches) return _watches.Select(watch => watch.Directory).ToArray(); }
    }

    public IDisposable Watch(string directory, Action<string?> changed)
    {
        if (Fails(directory))
            throw new IOException("The folder cannot be watched.");
        var entry = (directory, changed);
        lock (_watches)
            _watches.Add(entry);
        return new Stop(() => { lock (_watches) _watches.Remove(entry); });
    }

    /// <summary>An event for <paramref name="path"/> (null: events were lost) on every watch that covers it.</summary>
    public void Raise(string? path)
    {
        (string Directory, Action<string?> Changed)[] watches;
        lock (_watches)
            watches = _watches.ToArray();
        foreach (var (directory, changed) in watches)
            if (path == null || path.StartsWith(directory, StringComparison.OrdinalIgnoreCase))
                changed(path);
    }

    private sealed class Stop(Action stop) : IDisposable
    {
        public void Dispose() => stop();
    }
}

/// <summary>The checkout's change signal: roots, ignored paths, lost events, per-folder sequences (no Git).</summary>
public sealed class CheckoutWatchTests
{
    private static readonly string Root = Path.Combine(Path.GetTempPath(), "simplegit-watch-tests", "repo");
    private static readonly RepositoryLocation Main = new(Path.Combine(Root, ".git"), Path.Combine(Root, ".git"), Root, false);

    private static async Task<(CheckoutWatch Watch, FakeWatcher Fake)> WatchingAsync(RepositoryLocation location, FakeWatcher? fake = null)
    {
        fake ??= new FakeWatcher();
        var watch = new CheckoutWatch(fake);
        watch.Watch(location);
        var clock = System.Diagnostics.Stopwatch.StartNew();
        while (!watch.IsWatching(location) && clock.ElapsedMilliseconds < 5_000 && fake.Fails(location.WorktreePath!) == false)
            await Task.Delay(5, TestContext.Current.CancellationToken);
        return (watch, fake);
    }

    [Fact]
    public void The_working_tree_and_the_git_directories_are_separate_roots()
    {
        var gitDirectory = Path.Combine(Root, ".git");
        Assert.Equal([Root, gitDirectory], CheckoutWatch.Roots(Main).Select(root => root.Folder));
        var linkedPath = Path.Combine(Path.GetTempPath(), "simplegit-watch-tests", "linked");
        var linked = new RepositoryLocation(gitDirectory, Path.Combine(gitDirectory, "worktrees", "linked"), linkedPath, false);
        var roots = CheckoutWatch.Roots(linked);
        Assert.Equal([linkedPath, gitDirectory], roots.Select(root => root.Folder));
        // The linked worktree's own index is left out; the main checkout's index is a change of another checkout.
        Assert.True(roots[1].Ignores(Path.Combine(gitDirectory, "worktrees", "linked", "index")));
        Assert.False(roots[1].Ignores(Path.Combine(gitDirectory, "index")));
        Assert.True(roots[0].Ignores(Path.Combine(linkedPath, ".git")));
        var separate = new RepositoryLocation(gitDirectory, Path.Combine(Path.GetTempPath(), "simplegit-watch-tests", "modules", "lib"), linkedPath, false);
        Assert.Equal(3, CheckoutWatch.Roots(separate).Count);
    }

    [Fact]
    public async Task Working_files_and_references_count_but_objects_and_the_own_index_do_not()
    {
        var (watch, fake) = await WatchingAsync(Main);
        Assert.True(watch.IsWatching(Main));
        var start = watch.Sequence;
        fake.Raise(Path.Combine(Root, ".git", "objects", "ab", "cdef"));
        fake.Raise(Path.Combine(Root, ".git", "index"));
        fake.Raise(Path.Combine(Root, ".git", "index.lock"));
        fake.Raise(Path.Combine(Root, ".git", "fsmonitor--daemon", "cookies", "1"));
        Assert.Equal(start, watch.Sequence);
        fake.Raise(Path.Combine(Root, "src", "a.txt"));
        Assert.NotEqual(start, watch.Sequence);
        var afterFile = watch.Sequence;
        fake.Raise(Path.Combine(Root, ".git", "refs", "heads", "main"));
        Assert.NotEqual(afterFile, watch.Sequence);
        var afterRef = watch.Sequence;
        fake.Raise(null);
        Assert.NotEqual(afterRef, watch.Sequence);
        var afterLost = watch.Sequence;
        watch.MarkChanged();
        Assert.NotEqual(afterLost, watch.Sequence);
    }

    [Fact]
    public async Task A_folder_sequence_moves_only_for_events_below_it_or_lost_events()
    {
        var (watch, fake) = await WatchingAsync(Main);
        var submodule = Path.Combine(Root, "libs", "lib-a");
        var first = watch.SequenceUnder(submodule);
        Assert.NotNull(first);
        fake.Raise(Path.Combine(Root, "README.md"));
        fake.Raise(Path.Combine(Root, "libs", "lib-ab", "x.txt")); // a sibling whose name starts the same
        Assert.Equal(first, watch.SequenceUnder(submodule));
        fake.Raise(Path.Combine(submodule, "src", "one.txt"));
        var edited = watch.SequenceUnder(submodule);
        Assert.NotEqual(first, edited);
        fake.Raise(null);
        Assert.NotEqual(edited, watch.SequenceUnder(submodule));
    }

    [Fact]
    public async Task A_root_that_cannot_be_watched_means_not_watching()
    {
        var fake = new FakeWatcher { Fails = _ => true };
        var watch = new CheckoutWatch(fake);
        watch.Watch(Main);
        await Task.Delay(200, TestContext.Current.CancellationToken);
        Assert.False(watch.IsWatching(Main));
        Assert.Null(watch.SequenceUnder(Root));
    }

    [Fact]
    public async Task Stopping_drops_the_watches_and_no_watcher_never_watches()
    {
        var (watch, fake) = await WatchingAsync(Main);
        Assert.Equal(2, fake.Watched.Count);
        watch.Stop();
        Assert.Empty(fake.Watched);
        Assert.False(watch.IsWatching(Main));
        var none = new CheckoutWatch(null);
        none.Watch(Main);
        Assert.False(none.IsWatching(Main));
    }
}

/// <summary>
/// The activation refresh against real Git with a fake watcher: it reads nothing while nothing changed, and reads again
/// after an event, a lost event, a write by the app, or a change the stamps see. F5 always reads.
/// </summary>
public sealed class RefreshSkipTests : IAsyncLifetime
{
    private readonly string _root = TestGit.NewRoot();
    private readonly FakeWatcher _watcher = new();
    private string _repo = "";
    private ChangesHarness _harness = null!;

    public async ValueTask InitializeAsync()
    {
        _repo = TestGit.NewRepository(_root, "repo", ("a.txt", "one\n"), ("b.txt", "two\n"));
        TestGit.Write(_repo, "a.txt", "one edited\n");
        _harness = await ChangesHarness.OpenAsync(_repo, Path.Combine(_root, "settings.json"), watcher: _watcher);
        await _harness.WaitAsync(() => _harness.Shell.Workspace.Watch.IsWatching(_harness.Shell.Workspace.Session!.Location));
        // The read right after opening has no baseline (the watcher started after it): the first activation reads.
        await ActivateAsync();
    }

    public async ValueTask DisposeAsync()
    {
        await _harness.DisposeAsync();
        TestGit.Delete(_root);
    }

    private WorkspaceController Workspace => _harness.Shell.Workspace;

    /// <summary>Activation as the shell does it after its debounce; returns whether a status was read.</summary>
    private async Task<bool> ActivateAsync()
    {
        var generation = await _harness.Get(() => Workspace.Generation);
        var skipped = await _harness.Get(() => Workspace.RefreshesSkipped);
        await _harness.Do(Workspace.RefreshIfChanged);
        await _harness.WaitAsync(() => Workspace.Generation != generation || Workspace.RefreshesSkipped != skipped);
        await _harness.WhenIdleAsync();
        return await _harness.Get(() => Workspace.Generation != generation);
    }

    [Fact]
    public async Task An_unchanged_checkout_is_not_read_again()
    {
        Assert.False(await ActivateAsync());
        Assert.False(await ActivateAsync());
    }

    [Fact]
    public async Task An_edit_the_watcher_reports_is_read()
    {
        TestGit.Write(_repo, "b.txt", "two edited\n");
        _watcher.Raise(Path.Combine(_repo, "b.txt"));
        Assert.True(await ActivateAsync());
        Assert.Contains(await _harness.Get(() => _harness.Changes.Unstaged.Select(item => item.Path).ToArray()), path => path == "b.txt");
        Assert.False(await ActivateAsync());
    }

    [Fact]
    public async Task Object_files_alone_do_not_count()
    {
        _watcher.Raise(Path.Combine(_repo, ".git", "objects", "12", "3456"));
        Assert.False(await ActivateAsync());
    }

    [Fact]
    public async Task Lost_events_count_as_a_change()
    {
        _watcher.Raise(null);
        Assert.True(await ActivateAsync());
    }

    [Fact]
    public async Task A_commit_the_watcher_missed_is_seen_by_the_stamps()
    {
        TestGit.Run(_repo, "commit", "-q", "-am", "Commit from a terminal");
        Assert.True(await ActivateAsync());
        Assert.Empty(await _harness.Get(() => _harness.Changes.Unstaged.ToArray()));
    }

    [Fact]
    public async Task A_stash_the_watcher_missed_is_seen_by_the_stash_stamp()
    {
        TestGit.Run(_repo, "stash", "push", "-q");
        Assert.True(await ActivateAsync());
    }

    [Fact]
    public async Task A_write_by_the_app_counts_as_a_change()
    {
        await _harness.Do(() =>
        {
            var operation = _harness.Shell.Operations.Start("Writing…", OperationOptions.Write);
            operation.Complete();
        });
        Assert.True(await ActivateAsync());
    }

    [Fact]
    public async Task F5_always_reads()
    {
        var generation = await _harness.Get(() => Workspace.Generation);
        await _harness.RefreshAsync();
        Assert.NotEqual(generation, await _harness.Get(() => Workspace.Generation));
        // F5's read is a baseline too.
        Assert.False(await ActivateAsync());
    }
}
