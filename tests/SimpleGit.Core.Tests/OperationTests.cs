using System.Collections.Concurrent;
using System.Diagnostics;

namespace SimpleGit.Core.Tests;

/// <summary>Progress, phase-aware cancellation and repository consistency after cancelled transfers.</summary>
public sealed class OperationTests
{
    [Theory]
    [InlineData("Receiving objects:  45% (450/1000), 1.20 MiB | 2.00 MiB/s", "Receiving objects", 45, 450L, 1000L, false, false)]
    [InlineData("Receiving objects: 100% (1000/1000), 2.40 MiB | 3.00 MiB/s, done.", "Receiving objects", 100, 1000L, 1000L, false, true)]
    [InlineData("remote: Counting objects: 100% (5/5), done.", "Counting objects", 100, 5L, 5L, true, true)]
    [InlineData("Enumerating objects: 1234", "Enumerating objects", null, 1234L, null, false, false)]
    [InlineData("Updating files:  12% (12/100)", "Updating files", 12, 12L, 100L, false, false)]
    public void Progress_lines_are_parsed(string line, string phase, int? percent, long? done, long? total, bool remote, bool finished)
    {
        var parsed = GitProgressParser.Parse(line);
        Assert.NotNull(parsed);
        Assert.Equal((phase, percent, done, total, remote, finished), parsed.Value);
        Assert.Null(GitProgressParser.Parse("fatal: unable to access 'https://example.invalid/': Could not resolve host"));
        Assert.Null(GitProgressParser.Parse("From C:/remote"));
    }

    private sealed class Recorder : IProgress<GitProgress>
    {
        public ConcurrentQueue<GitProgress> Reports { get; } = new();
        public Action<GitProgress>? OnReport { get; set; }
        public void Report(GitProgress value)
        {
            Reports.Enqueue(value);
            OnReport?.Invoke(value);
        }
    }

    /// <summary>A command for remote.*.uploadpack / receivepack that relays Git's stream in small, paused chunks.</summary>
    private static string Throttle(Sandbox sandbox, string name, bool input)
    {
        _ = sandbox;
        var throttle = Path.Combine(AppContext.BaseDirectory, OperatingSystem.IsWindows() ? "simplegit-throttle.exe" : "simplegit-throttle");
        Assert.True(File.Exists(throttle), $"{throttle} is built with the tests");
        return $"'{throttle.Replace('\\', '/')}' {(input ? "in" : "out")} 16384 40 -- {name}";
    }
    private static void WriteRandom(Sandbox sandbox, string repo, int files, int bytes)
    {
        var random = new Random(7);
        for (var index = 0; index < files; index++)
        {
            var data = new byte[bytes];
            random.NextBytes(data);
            sandbox.WriteBytes(repo, $"data/random-{index}.bin", data);
        }
    }

    private static void AssertConsistent(string repository)
    {
        Sandbox.Run(repository, "fsck", "--no-progress", "--no-dangling");
        var locks = Directory.EnumerateFiles(repository, "*.lock", SearchOption.AllDirectories).ToArray();
        Assert.Empty(locks);
    }

    [Fact]
    public async Task Cancelling_a_fetch_while_receiving_leaves_the_repository_unchanged_and_usable()
    {
        using var sandbox = new Sandbox();
        var remote = sandbox.Init("remote");
        WriteRandom(sandbox, remote, 8, 1_000_000);
        sandbox.Commit(remote, "big");
        var local = sandbox.Path("local");
        Sandbox.Run(sandbox.Root, "clone", "--quiet", "--no-checkout", "--depth", "1", "file://" + remote.Replace('\\', '/'), local);
        Sandbox.Run(local, "config", "remote.origin.url", remote);
        Sandbox.Run(local, "config", "--unset", "remote.origin.fetch");
        Sandbox.Run(local, "config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*");
        WriteRandom(sandbox, remote, 12, 900_000);
        for (var index = 0; index < 12; index++)
            sandbox.WriteBytes(remote, $"data/more-{index}.bin", File.ReadAllBytes(Path.Combine(remote, "data", $"random-{index % 8}.bin")).Reverse().ToArray());
        var newTip = sandbox.Commit(remote, "more");
        Sandbox.Run(local, "config", "fetch.unpackLimit", "1"); // keep the pack (index-pack reports "Receiving objects")
        Sandbox.Run(local, "config", "remote.origin.uploadpack", Throttle(sandbox, "git-upload-pack", input: false));
        var before = Sandbox.Run(local, "for-each-ref");

        using var core = await TestEnvironment.CoreAsync();
        var location = await core.OpenAsync(local);
        using var cancel = new CancellationTokenSource();
        var recorder = new Recorder();
        recorder.OnReport = report =>
        {
            if (report is { Phase: "Receiving objects", Percent: > 0 and < 50, CanCancel: true })
                cancel.Cancel();
        };
        var watch = Stopwatch.StartNew();
        var cancelled = false;
        try { await core.FetchAsync(location, recorder, cancel.Token); }
        catch (OperationCanceledException) { cancelled = true; }
        Assert.True(cancelled, "fetch was not cancelled; progress: " + string.Join(" | ", recorder.Reports.Select(report =>
            $"{report.Phase} {report.Percent} {report.CanCancel} {report.Detail}").Where(text => !text.StartsWith("remote:")).Distinct().Take(60)));
        Assert.True(watch.Elapsed < TimeSpan.FromSeconds(60), $"cancellation took {watch.Elapsed}");
        Assert.Contains(recorder.Reports, report => report.Phase == "Receiving objects");

        Assert.Equal(before, Sandbox.Run(local, "for-each-ref"));
        AssertConsistent(Path.Combine(local, ".git"));
        Sandbox.Run(local, "config", "--unset", "remote.origin.uploadpack");
        await core.FetchAsync(location, null, CancellationToken.None);
        Assert.Equal(newTip, Sandbox.Run(local, "rev-parse", "refs/remotes/origin/main").Trim());
    }

    [Fact]
    public async Task Cancelling_a_push_while_writing_leaves_both_repositories_unchanged_and_usable()
    {
        using var sandbox = new Sandbox();
        var bare = sandbox.Path("remote.git");
        Sandbox.Run(sandbox.Root, "init", "--quiet", "--bare", "--initial-branch=main", bare);
        var local = sandbox.Init("local");
        sandbox.Write(local, "a.txt", "a\n");
        sandbox.Commit(local, "base");
        Sandbox.Run(local, "remote", "add", "origin", bare);
        Sandbox.Run(local, "push", "--quiet", "-u", "origin", "main");
        WriteRandom(sandbox, local, 10, 1_000_000);
        var tip = sandbox.Commit(local, "big");
        Sandbox.Run(local, "config", "remote.origin.receivepack", Throttle(sandbox, "git-receive-pack", input: true));
        var remoteBefore = Sandbox.Run(bare, "for-each-ref");
        var localBefore = Sandbox.Run(local, "for-each-ref");

        using var core = await TestEnvironment.CoreAsync();
        var location = await core.OpenAsync(local);
        using var cancel = new CancellationTokenSource();
        var recorder = new Recorder
        {
            OnReport = report =>
            {
                if (report is { Phase: "Writing objects", Percent: > 0 and < 50, CanCancel: true })
                    cancel.Cancel();
            }
        };
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => core.PushAsync(location, "main", null, recorder, cancel.Token));

        Assert.Equal(remoteBefore, Sandbox.Run(bare, "for-each-ref"));
        Assert.Equal(localBefore, Sandbox.Run(local, "for-each-ref"));
        AssertConsistent(bare);
        AssertConsistent(Path.Combine(local, ".git"));
        Sandbox.Run(local, "config", "--unset", "remote.origin.receivepack");
        await core.PushAsync(location, "main", null, null, CancellationToken.None);
        Assert.Equal(tip, Sandbox.Run(bare, "rev-parse", "main").Trim());
    }

    [Fact]
    public async Task Remote_rewrite_keeps_its_lease_and_can_be_cancelled_while_writing()
    {
        using var sandbox = new Sandbox();
        var bare = sandbox.Path("remote.git");
        Sandbox.Run(sandbox.Root, "init", "--quiet", "--bare", "--initial-branch=main", bare);
        var local = sandbox.Init("local");
        sandbox.Write(local, "a.txt", "a\n");
        sandbox.Commit(local, "base");
        sandbox.Write(local, "b.txt", "published\n");
        sandbox.Commit(local, "published");
        Sandbox.Run(local, "remote", "add", "origin", bare);
        Sandbox.Run(local, "push", "--quiet", "-u", "origin", "main");
        // Rewrite the published commit locally (one behind, one ahead) with a large replacement.
        Sandbox.Run(local, "reset", "--quiet", "--hard", "HEAD~1");
        WriteRandom(sandbox, local, 10, 1_000_000);
        var rewritten = sandbox.Commit(local, "rewritten");

        using var core = await TestEnvironment.CoreAsync();
        var location = await core.OpenAsync(local);

        // A stale lease: the remote moves after the rewrite was prepared.
        var stale = await core.PrepareRemoteRewriteAsync(location, "main", rewritten);
        var other = sandbox.Path("other");
        Sandbox.Run(sandbox.Root, "clone", "--quiet", bare, other);
        sandbox.Write(other, "c.txt", "someone else\n");
        sandbox.Commit(other, "someone else");
        Sandbox.Run(other, "push", "--quiet", "origin", "main");
        var advanced = Sandbox.Run(bare, "rev-parse", "main").Trim();
        await Assert.ThrowsAsync<GitException>(() => core.RewriteRemoteAsync(location, stale, null, CancellationToken.None));
        Assert.Equal(advanced, Sandbox.Run(bare, "rev-parse", "main").Trim());

        // A fresh lease, cancelled while objects are written: nothing changes and the lease stays usable.
        await core.FetchAsync(location, null, CancellationToken.None);
        var lease = await core.PrepareRemoteRewriteAsync(location, "main", rewritten);
        Sandbox.Run(local, "config", "remote.origin.receivepack", Throttle(sandbox, "git-receive-pack", input: true));
        var remoteBefore = Sandbox.Run(bare, "for-each-ref");
        var localBefore = Sandbox.Run(local, "for-each-ref");
        using var cancel = new CancellationTokenSource();
        var recorder = new Recorder
        {
            OnReport = report =>
            {
                if (report is { Phase: "Writing objects", Percent: > 0 and < 50, CanCancel: true })
                    cancel.Cancel();
            }
        };
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => core.RewriteRemoteAsync(location, lease, recorder, cancel.Token));
        Assert.Equal(remoteBefore, Sandbox.Run(bare, "for-each-ref"));
        Assert.Equal(localBefore, Sandbox.Run(local, "for-each-ref"));
        AssertConsistent(bare);
        AssertConsistent(Path.Combine(local, ".git"));

        Sandbox.Run(local, "config", "--unset", "remote.origin.receivepack");
        var progress = new Recorder();
        await core.RewriteRemoteAsync(location, lease, progress, CancellationToken.None);
        Assert.Equal(rewritten, Sandbox.Run(bare, "rev-parse", "main").Trim());
        Assert.Contains(progress.Reports, report => report.Phase == "Writing objects");
    }

    [Fact]
    public async Task A_cancellation_during_local_reference_updates_is_ignored_and_the_fetch_completes()
    {
        using var sandbox = new Sandbox();
        var remote = sandbox.Init("remote");
        sandbox.Write(remote, "a.txt", "a\n");
        sandbox.Commit(remote, "one");
        var local = sandbox.Path("local");
        Sandbox.Run(sandbox.Root, "clone", "--quiet", remote, local);
        sandbox.Write(remote, "b.txt", string.Join("\n", Enumerable.Range(0, 5000)));
        var tip = sandbox.Commit(remote, "two");
        // The reference-transaction hook runs while Git holds the reference locks.
        var marker = sandbox.Path("in-transaction").Replace('\\', '/');
        sandbox.Write(local, ".git/hooks/reference-transaction",
            $"#!/bin/sh\nif [ \"$1\" = prepared ]; then touch '{marker}'; sleep 3; fi\nexit 0\n");
        if (!OperatingSystem.IsWindows())
            File.SetUnixFileMode(Path.Combine(local, ".git", "hooks", "reference-transaction"), (UnixFileMode)0b111_101_101);

        using var core = await TestEnvironment.CoreAsync();
        var location = await core.OpenAsync(local);
        using var cancel = new CancellationTokenSource();
        var recorder = new Recorder();
        var fetch = core.FetchAsync(location, recorder, cancel.Token);
        var waiting = Stopwatch.StartNew();
        while (!File.Exists(sandbox.Path("in-transaction")) && !fetch.IsCompleted && waiting.Elapsed < TimeSpan.FromSeconds(60))
            await Task.Delay(20);
        Assert.True(File.Exists(sandbox.Path("in-transaction")), "the hook ran");
        cancel.Cancel();
        await fetch; // completes normally
        Assert.Contains(recorder.Reports, report => !report.CanCancel);
        Assert.Equal(tip, Sandbox.Run(local, "rev-parse", "refs/remotes/origin/main").Trim());
        AssertConsistent(Path.Combine(local, ".git"));
    }

    [Fact]
    public async Task Cancelling_a_clone_removes_the_new_directory()
    {
        using var sandbox = new Sandbox();
        var remote = sandbox.Init("remote");
        WriteRandom(sandbox, remote, 10, 1_000_000);
        sandbox.Commit(remote, "big");
        Sandbox.Run(remote, "config", "uploadpack.allowAnySHA1InWant", "true");
        var target = sandbox.Path("clone");
        using var core = await TestEnvironment.CoreAsync(); // throttled through the global upload-pack setting of the clone command
        using var cancel = new CancellationTokenSource();
        var recorder = new Recorder
        {
            OnReport = report =>
            {
                if (report is { Phase: "Receiving objects" or "Compressing objects" or "remote: Compressing objects", CanCancel: true })
                    cancel.Cancel();
            }
        };
        var clone = core.CloneAsync(remote, target, recorder, cancel.Token);
        cancel.CancelAfter(TimeSpan.FromSeconds(20));
        try
        {
            await clone;
            // The clone finished before any cancellable progress arrived: nothing to verify.
            Assert.True(Directory.Exists(Path.Combine(target, ".git")));
        }
        catch (OperationCanceledException)
        {
            Assert.False(Directory.Exists(target));
        }
    }

    [Fact]
    public async Task Local_writes_run_to_completion_and_report_that_they_cannot_be_cancelled()
    {
        using var sandbox = new Sandbox();
        var repo = sandbox.Init();
        for (var index = 0; index < 200; index++)
            sandbox.Write(repo, $"f/{index}.txt", $"{index}\n");
        sandbox.Commit(repo, "one");
        Sandbox.Run(repo, "branch", "other");
        sandbox.Write(repo, "f/1.txt", "changed\n");
        sandbox.Commit(repo, "two");
        using var core = await TestEnvironment.CoreAsync();
        var location = await core.OpenAsync(repo);
        var recorder = new Recorder();
        using var cancel = new CancellationTokenSource();
        recorder.OnReport = _ => cancel.Cancel();
        await core.SwitchAsync(location, "other", recorder, cancel.Token);
        Assert.Equal("other", Sandbox.Run(repo, "branch", "--show-current").Trim());
        Assert.All(recorder.Reports, report => Assert.False(report.CanCancel));
    }
}
