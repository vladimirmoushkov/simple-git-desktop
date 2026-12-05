using System.Diagnostics;
using GitWorktreeClient.Core;
using GitWorktreeClient.Workspace.Caching;
using GitWorktreeClient.Workspace.Comparison;
using GitWorktreeClient.Workspace.Threading;
using GitWorktreeClient.Workspace.Workflow;

namespace GitWorktreeClient.Workspace.Tests;

public sealed class LruCacheTests
{
    [Fact]
    public void Evicts_least_recently_used_entry_beyond_the_entry_limit()
    {
        var cache = new LruCache<string, int>(2);
        cache.Set("a", 1);
        cache.Set("b", 2);
        Assert.True(cache.TryGet("a", out _)); // a is now most recent
        cache.Set("c", 3);

        Assert.True(cache.TryGet("a", out _));
        Assert.False(cache.TryGet("b", out _));
        Assert.True(cache.TryGet("c", out _));
    }

    [Fact]
    public void Evicts_until_under_the_byte_limit_and_drops_oversized_entries()
    {
        var cache = new LruCache<string, byte[]>(10, maxBytes: 100, size: value => value.Length);
        cache.Set("a", new byte[40]);
        cache.Set("b", new byte[40]);
        cache.Set("c", new byte[40]);
        Assert.False(cache.TryGet("a", out _));
        Assert.Equal(80, cache.Bytes);

        cache.Set("huge", new byte[500]);
        Assert.False(cache.TryGet("huge", out _));
        Assert.Equal(2, cache.Count);
    }
}

public sealed class ComparisonKeyTests : IDisposable
{
    private readonly string _root = Path.Combine(Path.GetTempPath(), "gwc-key-" + Guid.NewGuid().ToString("N"));

    public ComparisonKeyTests()
    {
        Directory.CreateDirectory(Path.Combine(_root, ".git"));
        File.WriteAllText(Path.Combine(_root, ".git", "index"), "index-v1");
        File.WriteAllText(Path.Combine(_root, "file.txt"), "one\n");
    }

    private RepositoryLocation Location => new(Path.Combine(_root, ".git"), Path.Combine(_root, ".git"), _root, false);

    [Fact]
    public void Worktree_key_changes_when_the_file_changes()
    {
        var request = new DiffRequest(_root, "file.txt", null, DiffKind.Worktree);
        var before = ComparisonService.CreateKey(Location, request, head: "abc");
        Assert.Equal(before, ComparisonService.CreateKey(Location, request, head: "abc"));

        File.WriteAllText(Path.Combine(_root, "file.txt"), "one\ntwo\n");
        File.SetLastWriteTimeUtc(Path.Combine(_root, "file.txt"), DateTime.UtcNow.AddSeconds(5));
        Assert.NotEqual(before, ComparisonService.CreateKey(Location, request, head: "abc"));
    }

    [Fact]
    public void Worktree_key_changes_when_the_index_or_head_changes()
    {
        var request = new DiffRequest(_root, "file.txt", null, DiffKind.Index);
        var before = ComparisonService.CreateKey(Location, request, head: "abc");
        Assert.NotEqual(before, ComparisonService.CreateKey(Location, request, head: "def"));

        File.WriteAllText(Path.Combine(_root, ".git", "index"), "index-v2-longer");
        Assert.NotEqual(before, ComparisonService.CreateKey(Location, request, head: "abc"));
    }

    [Fact]
    public void Commit_key_is_immutable_and_ignores_the_worktree()
    {
        var commit = new string('a', 40);
        var parent = new string('b', 40);
        var request = new DiffRequest(_root, "file.txt", null, DiffKind.Commit, commit, parent);
        var key = ComparisonService.CreateKey(Location, request, head: "abc");
        File.WriteAllText(Path.Combine(_root, "file.txt"), "changed");

        Assert.True(key.IsImmutable);
        Assert.Null(key.Stamp);
        Assert.Equal(key, ComparisonService.CreateKey(Location, request, head: "zzz"));
        Assert.NotEqual(key, ComparisonService.CreateKey(Location, request with { IgnoreWhitespace = true }, head: "abc"));
    }

    public void Dispose()
    {
        try { Directory.Delete(_root, recursive: true); }
        catch (IOException) { }
    }
}

public sealed class LatestRequestTests
{
    [Fact]
    public void Beginning_a_request_cancels_and_retires_the_previous_one()
    {
        var latest = new LatestRequest();
        var first = latest.Begin();
        var second = latest.Begin();

        Assert.False(first.IsCurrent);
        Assert.True(first.Token.IsCancellationRequested);
        Assert.True(second.IsCurrent);

        latest.Cancel();
        Assert.False(second.IsCurrent);
        Assert.True(second.Token.IsCancellationRequested);
    }
}

/// <summary>Uses real Git in a temporary repository, like the existing integration harness.</summary>
public sealed class ComparisonWorkflowTests : IDisposable
{
    private readonly string _root = Path.Combine(Path.GetTempPath(), "gwc-flow-" + Guid.NewGuid().ToString("N"));
    private readonly GitRepository _git;

    public ComparisonWorkflowTests()
    {
        var executable = GitRepository.FindGit() ?? throw new InvalidOperationException("Git is required for this test.");
        _git = new GitRepository(executable);
        Directory.CreateDirectory(_root);
        Git(executable, "init", "--quiet", "--initial-branch=main");
        Git(executable, "config", "user.name", "Test");
        Git(executable, "config", "user.email", "test@example.invalid");
        File.WriteAllText(Path.Combine(_root, "a.txt"), "a1\na2\n");
        File.WriteAllText(Path.Combine(_root, "b.txt"), string.Concat(Enumerable.Range(0, 3000).Select(i => $"b{i}\n")));
        Git(executable, "add", "-A");
        Git(executable, "commit", "--quiet", "-m", "base");
        File.WriteAllText(Path.Combine(_root, "a.txt"), "a1\nA2\n");
        File.WriteAllText(Path.Combine(_root, "b.txt"), string.Concat(Enumerable.Range(0, 3000).Select(i => $"B{i}\n")));
    }

    private void Git(string executable, params string[] args)
    {
        var info = new ProcessStartInfo(executable) { WorkingDirectory = _root, UseShellExecute = false, RedirectStandardOutput = true, RedirectStandardError = true };
        foreach (var arg in args)
            info.ArgumentList.Add(arg);
        using var process = Process.Start(info)!;
        process.WaitForExit();
        Assert.Equal(0, process.ExitCode);
    }

    [Fact]
    public async Task Latest_selection_wins_and_an_older_result_is_never_shown()
    {
        var location = await _git.OpenAsync(_root);
        var service = new ComparisonService();
        var workflow = new ComparisonWorkflow(InlineDispatcher.Instance, service, "Select a file");
        var shown = new List<string>();
        workflow.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName == nameof(ComparisonWorkflow.Document) && workflow.Document is { } document)
                lock (shown) shown.Add(document.Request.Path);
        };
        var completed = new TaskCompletionSource<ComparisonDocument>(TaskCreationOptions.RunContinuationsAsynchronously);
        workflow.DocumentCompleted += document => completed.TrySetResult(document);

        // Ask for the large file, then immediately for the small one.
        workflow.Show(_git, location, new DiffRequest(_root, "b.txt", null, DiffKind.Worktree), head: null);
        workflow.Show(_git, location, new DiffRequest(_root, "a.txt", null, DiffKind.Worktree), head: null);

        var result = await completed.Task.WaitAsync(TimeSpan.FromSeconds(30));
        await Task.Delay(300);
        Assert.Equal("a.txt", result.Request.Path);
        Assert.Equal("a.txt", workflow.Document!.Request.Path);
        Assert.DoesNotContain("b.txt", shown);
    }

    [Fact]
    public async Task Completed_worktree_comparison_is_reused_until_the_file_changes()
    {
        var location = await _git.OpenAsync(_root);
        var service = new ComparisonService();
        var request = new DiffRequest(_root, "a.txt", null, DiffKind.Worktree);

        var key = ComparisonService.CreateKey(location, request, head: null);
        var document = service.Start(_git, location, key, request, CancellationToken.None, out var completion);
        await completion.WaitAsync(TimeSpan.FromSeconds(30));
        Assert.True(document.IsComplete);
        Assert.True(service.TryGetCached(ComparisonService.CreateKey(location, request, head: null), out var cached));
        Assert.Same(document, cached);

        File.WriteAllText(Path.Combine(_root, "a.txt"), "a1\nA2\nA3\n");
        File.SetLastWriteTimeUtc(Path.Combine(_root, "a.txt"), DateTime.UtcNow.AddSeconds(5));
        Assert.False(service.TryGetCached(ComparisonService.CreateKey(location, request, head: null), out _));
    }

    public void Dispose()
    {
        try
        {
            foreach (var file in Directory.EnumerateFiles(_root, "*", SearchOption.AllDirectories))
                File.SetAttributes(file, FileAttributes.Normal);
            Directory.Delete(_root, recursive: true);
        }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
    }
}
