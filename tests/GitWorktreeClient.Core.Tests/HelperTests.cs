using System.Diagnostics;

namespace GitWorktreeClient.Core.Tests;

/// <summary>
/// The helper count is one number for the whole process, so these tests do not run beside other test classes, whose
/// repositories start helpers of their own.
/// </summary>
[CollectionDefinition("Helper processes", DisableParallelization = true)]
public sealed class HelperProcessesCollection;

[Collection("Helper processes")]
public sealed class HelperTests
{
    [Fact]
    public async Task Cancelled_requests_never_leave_bytes_for_the_next_request()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        var large = new string('L', 1_900_000) + "\n";
        sandbox.Write(repo, "large.txt", large);
        sandbox.Write(repo, "small.txt", "small\n");
        var tip = sandbox.Commit(repo);
        using var core = await TestEnvironment.CoreAsync(options => options.ObjectContent = ReadRoute.Helper);
        var location = await core.OpenAsync(repo);
        var largeRequest = new DiffRequest(repo, "large.txt", null, DiffKind.Commit, tip);
        var smallRequest = new DiffRequest(repo, "small.txt", null, DiffKind.Commit, tip);
        Assert.Equal("small\n", await core.ReadDiffSideAsync(smallRequest, old: false));

        var cancellations = 0;
        for (var round = 0; round < 20; round++)
        {
            using var cancel = new CancellationTokenSource();
            var read = core.ReadDiffSideAsync(largeRequest, old: false, cancel.Token);
            cancel.CancelAfter(round % 4); // 0..3 ms: before, during and after the response
            try
            {
                Assert.Equal(large, await read);
            }
            catch (OperationCanceledException)
            {
                cancellations++;
            }
            // Whatever happened, the next answer is exactly the next object.
            Assert.Equal("small\n", await core.ReadDiffSideAsync(smallRequest, old: false));
        }
        Assert.True(cancellations > 0, "some requests were cancelled");
    }

    [Fact]
    public async Task Helpers_stop_on_close_and_dispose_and_never_lock_the_index()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "a\n");
        var tip = sandbox.Commit(repo);
        var core = await TestEnvironment.CoreAsync();
        var location = await core.OpenAsync(repo);
        await core.WarmUpAsync(location);
        Assert.Equal(2, core.HelpersStarted);
        var running = Process.GetProcesses().Count(process => SafeName(process) == "git");

        // Helpers run with GIT_OPTIONAL_LOCKS=0 and never write: Git can take the index lock meanwhile.
        sandbox.Write(repo, "a.txt", "b\n");
        Sandbox.Run(repo, "add", "a.txt");
        Assert.False(File.Exists(Path.Combine(repo, ".git", "index.lock")));

        core.CloseRepository(location);
        Assert.Equal("a\n", await core.ReadDiffSideAsync(new DiffRequest(repo, "a.txt", null, DiffKind.Commit, tip), old: false));
        Assert.Equal(3, core.HelpersStarted); // restarted on demand after close
        core.Dispose();
        // The helpers exit after Dispose returns; on a busy machine that takes longer than a fixed half second.
        for (var waited = 0; CountHelpers() > 0 && waited < 15_000; waited += 100)
            await Task.Delay(100);
        Assert.Equal(0, CountHelpers());
        _ = running;
    }

    [Fact]
    public async Task A_write_through_the_library_releases_helpers_first()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "a\n");
        sandbox.Commit(repo);
        using var core = await TestEnvironment.CoreAsync();
        var location = await core.OpenAsync(repo);
        await core.WarmUpAsync(location);
        Assert.True(CountHelpers() >= 2);
        var linked = sandbox.Path("linked");
        await core.AddWorktreeAsync(location, linked, "feature", "main");
        var worktree = (await core.ListWorktreesAsync(location)).Single(item => item.Branch == "feature");
        await core.WarmUpAsync(await core.OpenAsync(linked));
        // Removing a linked worktree works although helpers were running for it.
        await core.RemoveWorktreeAsync(location, worktree);
        Assert.False(Directory.Exists(linked));
    }

    [Fact]
    public async Task Removing_a_worktree_finishes_while_a_reader_still_holds_its_entry()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        sandbox.Write(repo, "a.txt", "a\n");
        sandbox.Commit(repo);
        using var core = await TestEnvironment.CoreAsync();
        var location = await core.OpenAsync(repo);
        var linked = sandbox.Path("held");
        await core.AddWorktreeAsync(location, linked, "held", "main");
        // Another worktree whose folder is unavailable (a drive that is not connected): finishing the removal must not
        // drop it, as a repository-wide prune would.
        var away = sandbox.Path("away");
        await core.AddWorktreeAsync(location, away, "away", "main");
        Directory.Move(away, away + "-unplugged");
        var worktree = (await core.ListWorktreesAsync(location)).Single(item => item.Branch == "held");
        // A reader with a file of the worktree's entry open. Windows refuses to delete the entry until it closes, so
        // Git removes the working folder and then fails; the removal is finished once the reader is done.
        var reader = new FileStream(Path.Combine(repo, ".git", "worktrees", "held", "HEAD"), FileMode.Open, FileAccess.Read, FileShare.Read);
        _ = Task.Delay(600).ContinueWith(_ => reader.Dispose(), TaskScheduler.Default);
        await core.RemoveWorktreeAsync(location, worktree);
        Assert.False(Directory.Exists(linked));
        Assert.False(Directory.Exists(Path.Combine(repo, ".git", "worktrees", "held")));
        var left = await core.ListWorktreesAsync(location);
        Assert.DoesNotContain(left, item => item.Branch == "held");
        Assert.Contains(left, item => item.Branch == "away");
        Assert.True(Directory.Exists(Path.Combine(repo, ".git", "worktrees", "away")));
    }

    private static int CountHelpers() => HelperRegistryCount();

    private static int HelperRegistryCount() => HelperRegistry.Count;

    private static string SafeName(Process process)
    {
        try { return process.ProcessName; }
        catch (InvalidOperationException) { return ""; }
    }
}
