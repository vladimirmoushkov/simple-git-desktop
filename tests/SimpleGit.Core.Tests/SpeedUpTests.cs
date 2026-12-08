using System.Diagnostics;
using System.Text;

namespace SimpleGit.Core.Tests;

/// <summary>
/// Git's speed-ups (file monitor and untracked cache) against real Git in disposable repositories: detection, apply and
/// remove in the repository and its initialized submodules, refusals, simulated unsupported platforms, and deleting or
/// moving a worktree whose file monitor daemon runs. Every daemon a test starts is stopped before it ends.
/// </summary>
public sealed class SpeedUpTests
{
    private static readonly bool DaemonPlatform = OperatingSystem.IsWindows() || OperatingSystem.IsMacOS();

    [Fact]
    public void The_Git_build_line_gives_the_version_and_the_daemon_feature()
    {
        Assert.Equal((new Version(2, 46, 2), true),
            GitRepository.ParseGitBuild("git version 2.46.2.windows.1\ncpu: x86_64\nfeature: fsmonitor--daemon\nzlib: 1.3.1\n"));
        Assert.Equal((new Version(2, 39, 5), false), GitRepository.ParseGitBuild("git version 2.39.5 (Apple Git-154)\ncpu: arm64\n"));
        Assert.Equal((new Version(2, 37, 0), true), GitRepository.ParseGitBuild("git version 2.37\r\nfeature: fsmonitor--daemon\r\n"));
    }

    [Fact]
    public async Task The_version_line_is_the_first_line_git_version_prints()
    {
        var core = await TestEnvironment.CoreAsync();
        var line = await core.ReadVersionAsync(TestContext.Current.CancellationToken);
        Assert.Matches(@"^git version \d+\.\d+", line);
        Assert.DoesNotContain('\n', line);
        Assert.Equal(line, line.Trim());
    }

    [Fact]
    public async Task Read_reports_support_and_the_local_values_without_writing()
    {
        using var sandbox = new Sandbox();
        var repo = InitWithCommit(sandbox);
        var core = await TestEnvironment.CoreAsync();
        var location = await core.OpenAsync(repo);
        var config = File.ReadAllText(Path.Combine(repo, ".git", "config"));

        var state = await core.ReadSpeedUpAsync(location);
        Assert.False(state.FileMonitorOn);
        Assert.False(state.UntrackedCacheOn);
        Assert.False(state.IsOn);
        if (OperatingSystem.IsWindows())
            Assert.True(state.FileMonitorSupported, state.FileMonitorUnavailable);
        if (OperatingSystem.IsLinux())
            Assert.Equal("Git's file monitor runs on Windows and macOS.", state.FileMonitorUnavailable);
        Assert.Equal(config, File.ReadAllText(Path.Combine(repo, ".git", "config")));
        Assert.Equal(["a.txt"], Directory.EnumerateFileSystemEntries(repo).Select(Path.GetFileName).Where(name => name != ".git"));

        Sandbox.Run(repo, "config", "core.untrackedCache", "true");
        Sandbox.Run(repo, "config", "core.fsmonitor", "C:/tools/watchman-hook");
        state = await core.ReadSpeedUpAsync(location);
        Assert.True(state.UntrackedCacheOn);
        Assert.True(state.CustomFileMonitor);
        Assert.False(state.FileMonitorOn);
        Assert.True(state.IsOn);
    }

    [Fact]
    public async Task Apply_sets_the_local_keys_and_writes_the_caches_and_remove_takes_them_out()
    {
        using var sandbox = new Sandbox();
        var repo = InitWithCommit(sandbox);
        sandbox.Write(repo, "build/output.txt", "untracked\n");
        var core = await TestEnvironment.CoreAsync();
        var location = await core.OpenAsync(repo);
        var global = File.ReadAllText(Path.Combine(TestEnvironment.Home, ".gitconfig"));
        try
        {
            var state = await core.ReadSpeedUpAsync(location);
            var applied = await core.ApplySpeedUpAsync(location);

            Assert.Equal(new GitSpeedUpResult(state.FileMonitorSupported, true, 0), applied);
            Assert.Equal("true", LocalValue(repo, "core.untrackedCache"));
            Assert.Equal(state.FileMonitorSupported ? "true" : null, LocalValue(repo, "core.fsmonitor"));
            var extensions = Extensions(repo);
            Assert.Contains("UNTR", extensions);
            Assert.Equal(state.FileMonitorSupported, extensions.Contains("FSMN"));
            Assert.Equal(state.FileMonitorSupported, DaemonRunning(repo));
            Assert.True((await core.ReadSpeedUpAsync(location)).IsOn);
            // Never the global or system configuration; the working tree keeps only its own files.
            Assert.Equal(global, File.ReadAllText(Path.Combine(TestEnvironment.Home, ".gitconfig")));
            Assert.Equal(["a.txt", "build"], Directory.EnumerateFileSystemEntries(repo).Select(Path.GetFileName)
                .Where(name => name != ".git").Order(StringComparer.Ordinal));

            await core.RemoveSpeedUpAsync(location);

            Assert.Null(LocalValue(repo, "core.untrackedCache"));
            Assert.Null(LocalValue(repo, "core.fsmonitor"));
            Assert.DoesNotContain("UNTR", Extensions(repo));
            Assert.DoesNotContain("FSMN", Extensions(repo));
            Assert.False(DaemonRunning(repo));
            Assert.False((await core.ReadSpeedUpAsync(location)).IsOn);
            Assert.Equal(global, File.ReadAllText(Path.Combine(TestEnvironment.Home, ".gitconfig")));
            Assert.Empty(Directory.EnumerateFiles(Path.Combine(repo, ".git"), "*.lock", SearchOption.AllDirectories));
        }
        finally
        {
            StopDaemon(repo);
        }
    }

    [Fact]
    public async Task Initialized_submodules_get_the_settings_in_their_own_configuration()
    {
        using var sandbox = new Sandbox();
        var library = InitWithCommit(sandbox, "library");
        var manual = InitWithCommit(sandbox, "manual");
        var nested = InitWithCommit(sandbox, "nested");
        Sandbox.Run(library, "-c", "protocol.file.allow=always", "submodule", "add", "--quiet", nested, "deps/nested");
        Sandbox.Run(library, "commit", "--quiet", "-m", "Add nested");
        var repo = InitWithCommit(sandbox, "orchard");
        Sandbox.Run(repo, "-c", "protocol.file.allow=always", "submodule", "add", "--quiet", library, "vendor/library");
        Sandbox.Run(repo, "-c", "protocol.file.allow=always", "submodule", "add", "--quiet", manual, "vendor/manual");
        Sandbox.Run(repo, "-c", "protocol.file.allow=always", "submodule", "update", "--init", "--recursive", "--quiet");
        Sandbox.Run(repo, "commit", "--quiet", "-m", "Add submodules");
        // vendor/manual is declared but not initialized: its folder belongs to the superproject.
        Sandbox.Run(repo, "submodule", "deinit", "--quiet", "--force", "vendor/manual");
        var libraryCheckout = Path.Combine(repo, "vendor", "library");
        var nestedCheckout = Path.Combine(libraryCheckout, "deps", "nested");
        var manualConfig = Path.Combine(repo, ".git", "modules", "vendor", "manual", "config");
        var manualBefore = File.ReadAllText(manualConfig);
        var core = await TestEnvironment.CoreAsync();
        var location = await core.OpenAsync(repo);
        string[] checkouts = [repo, libraryCheckout, nestedCheckout];
        try
        {
            var supported = (await core.ReadSpeedUpAsync(location)).FileMonitorSupported;
            var applied = await core.ApplySpeedUpAsync(location);

            Assert.Equal(2, applied.Submodules);
            foreach (var checkout in checkouts)
            {
                Assert.Equal("true", LocalValue(checkout, "core.untrackedCache"));
                Assert.Equal(supported ? "true" : null, LocalValue(checkout, "core.fsmonitor"));
            }
            // Each in its own configuration file, never the superproject's for the submodule.
            Assert.Contains("untrackedcache = true", File.ReadAllText(Path.Combine(repo, ".git", "modules", "vendor", "library", "config")),
                StringComparison.OrdinalIgnoreCase);
            Assert.Single(Occurrences(File.ReadAllText(Path.Combine(repo, ".git", "config")), "untrackedCache"));
            Assert.Equal(manualBefore, File.ReadAllText(manualConfig));
            Assert.Empty(Directory.EnumerateFileSystemEntries(Path.Combine(repo, "vendor", "manual")));

            await core.RemoveSpeedUpAsync(location);

            foreach (var checkout in checkouts)
            {
                Assert.Null(LocalValue(checkout, "core.untrackedCache"));
                Assert.Null(LocalValue(checkout, "core.fsmonitor"));
                Assert.False(DaemonRunning(checkout));
            }
            Assert.Equal(manualBefore, File.ReadAllText(manualConfig));
        }
        finally
        {
            foreach (var checkout in checkouts)
                StopDaemon(checkout);
        }
    }

    [Fact]
    public async Task After_the_warm_up_the_refresh_and_the_submodule_read_use_the_untracked_cache()
    {
        using var sandbox = new Sandbox();
        var library = InitWithCommit(sandbox, "library");
        var repo = InitWithCommit(sandbox, "orchard");
        Sandbox.Run(repo, "-c", "protocol.file.allow=always", "submodule", "add", "--quiet", library, "vendor/library");
        Sandbox.Run(repo, "commit", "--quiet", "-m", "Add library");
        var submodule = Path.Combine(repo, "vendor", "library");
        for (var index = 0; index < 12; index++)
        {
            sandbox.Write(repo, $"build/out{index}/result.txt", "built\n");
            sandbox.Write(submodule, $"scratch/notes{index}/draft.txt", "draft\n");
        }
        // Git re-reads a folder whose time is not older than the index (racy); these were written a moment ago.
        var past = DateTime.UtcNow.AddMinutes(-5);
        foreach (var folder in Directory.EnumerateDirectories(repo, "*", SearchOption.AllDirectories)
                     .Where(folder => !folder.Split(Path.DirectorySeparatorChar).Contains(".git")).Append(repo))
            Directory.SetLastWriteTimeUtc(folder, past);
        var core = await TestEnvironment.CoreAsync();
        // The untracked cache alone: no file monitor daemon in this test.
        core.SpeedUp = new SpeedUpPlatform { HasFileMonitorDaemon = false };
        var location = await core.OpenAsync(repo);
        // The refresh's own command in this repository (no submodule ignore rules: not recursive).
        var refresh = GitRepository.StatusArguments(submoduleContent: !core.CanLeaveSubmoduleContent(location));
        Assert.Contains("--ignore-submodules=dirty", refresh);

        var before = DirectoryReads(sandbox, repo, refresh);
        var beforeSubmodule = DirectoryReads(sandbox, submodule, GitRepository.SubmoduleStatusArguments);
        Assert.True(before.Visited > 0 && before.Opendir == null, $"no untracked cache yet: {before}");
        Assert.True(beforeSubmodule.Visited > 0 && beforeSubmodule.Opendir == null, $"no untracked cache yet: {beforeSubmodule}");

        await core.ApplySpeedUpAsync(location);

        // The refresh never writes the index: what the warm-up stored is what it finds, in the same untracked mode.
        var after = DirectoryReads(sandbox, repo, refresh);
        var afterSubmodule = DirectoryReads(sandbox, submodule, GitRepository.SubmoduleStatusArguments);
        Assert.True(after.Opendir == 0, $"the refresh reads no folder again: {after} (before {before})");
        Assert.True(afterSubmodule.Opendir == 0, $"the submodule read reads no folder again: {afterSubmodule} (before {beforeSubmodule})");
        // A second refresh finds the same cache.
        Assert.Equal(0, DirectoryReads(sandbox, repo, refresh).Opendir);
    }

    /// <summary>Git's trace2 counters of a status's untracked-files scan: folders visited, and folders opened again
    /// (<c>opendir</c>, only reported while an untracked cache is in use). The first process's scan counts.</summary>
    private sealed record ScanCounters(int Visited, int? Opendir);

    private static ScanCounters DirectoryReads(Sandbox sandbox, string directory, IReadOnlyList<string> args)
    {
        var trace = sandbox.Path($"trace2-{Guid.NewGuid():N}.txt");
        // Per process, never process-wide; GIT_OPTIONAL_LOCKS=0 as the refresh runs it (Sandbox sets it).
        Sandbox.RunWith(new Dictionary<string, string> { ["GIT_TRACE2_PERF"] = trace }, directory, [.. args]);
        var lines = File.ReadAllLines(trace).Where(line => line.Contains("| data ", StringComparison.Ordinal) &&
                                                           line.Contains("read_directo", StringComparison.Ordinal)).ToArray();
        int? Counter(string name) => lines.Select(line => System.Text.RegularExpressions.Regex.Match(line, $@"\.{name}:(\d+)\s*$"))
            .Where(match => match.Success).Select(match => (int?)int.Parse(match.Groups[1].Value)).FirstOrDefault();
        return new ScanCounters(Counter("directories-visited") ?? 0, Counter("opendir"));
    }

    [Fact]
    public async Task A_folder_that_is_not_a_checkout_top_or_a_bare_repository_is_refused_without_writing()
    {
        using var sandbox = new Sandbox();
        var plain = sandbox.Path("plain");
        Directory.CreateDirectory(plain);
        var repo = InitWithCommit(sandbox);
        var inside = Directory.CreateDirectory(Path.Combine(repo, "docs")).FullName;
        var bare = sandbox.Path("bare.git");
        Sandbox.Run(sandbox.Root, "init", "--quiet", "--bare", bare);
        var config = File.ReadAllText(Path.Combine(repo, ".git", "config"));
        var core = await TestEnvironment.CoreAsync();

        await Assert.ThrowsAsync<GitException>(() => core.OpenAsync(plain));
        foreach (var location in new[]
                 {
                     new RepositoryLocation(Path.Combine(plain, ".git"), Path.Combine(plain, ".git"), plain, false),
                     new RepositoryLocation(Path.Combine(repo, ".git"), Path.Combine(repo, ".git"), inside, false),
                     await core.OpenAsync(bare)
                 })
        {
            await Assert.ThrowsAsync<GitException>(() => core.ReadSpeedUpAsync(location));
            await Assert.ThrowsAsync<GitException>(() => core.ApplySpeedUpAsync(location));
            await Assert.ThrowsAsync<GitException>(() => core.RemoveSpeedUpAsync(location));
        }
        Assert.Equal(config, File.ReadAllText(Path.Combine(repo, ".git", "config")));
        Assert.Null(LocalValue(bare, "core.untrackedCache"));
        Assert.Empty(Directory.EnumerateFileSystemEntries(plain));
    }

    [Theory]
    [InlineData("linux")]
    [InlineData("old-git")]
    [InlineData("no-daemon-build")]
    public async Task Without_a_file_monitor_only_the_untracked_cache_is_turned_on(string simulated)
    {
        using var sandbox = new Sandbox();
        var repo = InitWithCommit(sandbox);
        var core = await TestEnvironment.CoreAsync();
        core.SpeedUp = simulated switch
        {
            "linux" => new SpeedUpPlatform { HasFileMonitorDaemon = false },
            "old-git" => new SpeedUpPlatform { HasFileMonitorDaemon = true, Git = (new Version(2, 36, 1), true) },
            _ => new SpeedUpPlatform { HasFileMonitorDaemon = true, Git = (new Version(2, 46, 0), false) }
        };
        var location = await core.OpenAsync(repo);
        try
        {
            var state = await core.ReadSpeedUpAsync(location);
            Assert.False(state.FileMonitorSupported);
            Assert.Equal(simulated switch
            {
                "linux" => "Git's file monitor runs on Windows and macOS.",
                "old-git" => "Git's file monitor needs Git 2.37 or later (this is 2.36.1).",
                _ => "This Git was built without its file monitor."
            }, state.FileMonitorUnavailable);

            var applied = await core.ApplySpeedUpAsync(location);

            Assert.Equal(new GitSpeedUpResult(false, true, 0), applied);
            Assert.Equal("true", LocalValue(repo, "core.untrackedCache"));
            Assert.Null(LocalValue(repo, "core.fsmonitor"));
            Assert.False(DaemonRunning(repo));
            Assert.True((await core.ReadSpeedUpAsync(location)).IsOn);
        }
        finally
        {
            StopDaemon(repo);
        }
    }

    [Fact]
    public async Task On_a_network_drive_the_file_monitor_is_skipped_and_the_untracked_cache_follows_Gits_test()
    {
        using var sandbox = new Sandbox();
        var repo = InitWithCommit(sandbox);
        var core = await TestEnvironment.CoreAsync();
        var tested = new List<string>();
        var passes = false;
        core.SpeedUp = new SpeedUpPlatform
        {
            HasFileMonitorDaemon = true, Git = (new Version(2, 46, 0), true), IsNetworkPath = _ => true,
            UntrackedCacheTest = (path, _) => { tested.Add(path); return Task.FromResult(passes); }
        };
        var location = await core.OpenAsync(repo);
        try
        {
            Assert.Equal("Git's file monitor does not run on a network drive.", (await core.ReadSpeedUpAsync(location)).FileMonitorUnavailable);
            Assert.Empty(tested);

            Assert.Equal(new GitSpeedUpResult(false, false, 0), await core.ApplySpeedUpAsync(location));
            Assert.Single(tested);
            Assert.Null(LocalValue(repo, "core.untrackedCache"));
            Assert.Null(LocalValue(repo, "core.fsmonitor"));

            passes = true;
            Assert.Equal(new GitSpeedUpResult(false, true, 0), await core.ApplySpeedUpAsync(location));
            Assert.Equal("true", LocalValue(repo, "core.untrackedCache"));
            Assert.Null(LocalValue(repo, "core.fsmonitor"));
        }
        finally
        {
            StopDaemon(repo);
        }
    }

    [Fact]
    public async Task A_file_monitor_hook_the_user_configured_is_kept()
    {
        using var sandbox = new Sandbox();
        var repo = InitWithCommit(sandbox);
        const string hook = ".git/hooks/query-watchman";
        Sandbox.Run(repo, "config", "core.fsmonitor", hook);
        var core = await TestEnvironment.CoreAsync();
        // A platform without the daemon: the hook is never run by these checks either way.
        var location = await core.OpenAsync(repo);
        try
        {
            core.SpeedUp = new SpeedUpPlatform { HasFileMonitorDaemon = true, Git = (new Version(2, 46, 0), true) };
            // The hook does not exist: Git treats a missing hook as "no file monitor" and the status still succeeds.
            var applied = await core.ApplySpeedUpAsync(location);
            Assert.True(applied.FileMonitor);
            Assert.Equal(hook, LocalValue(repo, "core.fsmonitor"));
            Assert.Equal("true", LocalValue(repo, "core.untrackedCache"));

            await core.RemoveSpeedUpAsync(location);
            Assert.Equal(hook, LocalValue(repo, "core.fsmonitor"));
            Assert.Null(LocalValue(repo, "core.untrackedCache"));
        }
        finally
        {
            StopDaemon(repo);
        }
    }

    [Fact]
    public async Task A_worktree_whose_file_monitor_runs_can_be_deleted()
    {
        if (!DaemonPlatform)
            Assert.Skip("Git's file monitor daemon runs on Windows and macOS.");
        using var sandbox = new Sandbox();
        var repo = InitWithCommit(sandbox);
        var linked = sandbox.Path("orchard-review");
        Sandbox.Run(repo, "worktree", "add", "--quiet", "-b", "review", linked);
        Sandbox.Run(repo, "config", "core.fsmonitor", "true");
        try
        {
            StartDaemon(linked);
            Assert.True(DaemonRunning(linked));
            var core = await TestEnvironment.CoreAsync();
            var location = await core.OpenAsync(repo);
            var tree = (await core.ListWorktreesAsync(location)).Single(item => !item.IsMain);

            await core.RemoveWorktreeAsync(location, tree);

            Assert.False(Directory.Exists(linked));
            Assert.Single(await core.ListWorktreesAsync(location));
        }
        finally
        {
            StopDaemon(linked);
            StopDaemon(repo);
        }
    }

    [Fact]
    public async Task A_worktree_whose_file_monitor_runs_can_be_moved_and_its_daemon_is_stopped_first()
    {
        if (!DaemonPlatform)
            Assert.Skip("Git's file monitor daemon runs on Windows and macOS.");
        using var sandbox = new Sandbox();
        var repo = InitWithCommit(sandbox);
        var linked = sandbox.Path("orchard-review");
        var moved = sandbox.Path("moved", "orchard-review");
        Directory.CreateDirectory(sandbox.Path("moved"));
        Sandbox.Run(repo, "worktree", "add", "--quiet", "-b", "review", linked);
        Sandbox.Run(repo, "config", "core.fsmonitor", "true");
        try
        {
            StartDaemon(linked);
            Assert.True(DaemonRunning(linked));
            var core = await TestEnvironment.CoreAsync();
            var location = await core.OpenAsync(repo);
            var tree = (await core.ListWorktreesAsync(location)).Single(item => !item.IsMain);

            await core.MoveWorktreeAsync(location, tree, moved);

            Assert.False(Directory.Exists(linked));
            Assert.True(File.Exists(Path.Combine(moved, "a.txt")));
            // Without the stop Git's daemon would still be watching the moved worktree.
            Assert.False(DaemonRunning(moved));
        }
        finally
        {
            StopDaemon(moved);
            StopDaemon(linked);
            StopDaemon(repo);
        }
    }

    [Fact]
    public async Task A_commit_that_waits_behind_a_speed_up_is_counted_until_the_speed_up_ends()
    {
        using var sandbox = new Sandbox();
        var repo = InitWithCommit(sandbox);
        var core = await TestEnvironment.CoreAsync();
        var inside = new TaskCompletionSource();
        var release = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        // A network drive runs the untracked-cache test inside the write lock: here it waits until released.
        core.SpeedUp = new SpeedUpPlatform
        {
            HasFileMonitorDaemon = false, IsNetworkPath = _ => true,
            UntrackedCacheTest = (_, _) => { inside.TrySetResult(); return release.Task; }
        };
        var location = await core.OpenAsync(repo);
        try
        {
            var applying = core.ApplySpeedUpAsync(location);
            await inside.Task.WaitAsync(TimeSpan.FromSeconds(60));
            Assert.Equal(0, core.WritesWaitingBehind(location, GitRepository.SpeedUpWrite));

            sandbox.Write(repo, "a.txt", "changed\n");
            var commit = Task.Run(async () =>
            {
                await core.StageAsync(location, new Change("a.txt", null, '.', 'M', false, false));
                await core.CommitAsync(location, "Change a");
            });
            var clock = Stopwatch.StartNew();
            while (core.WritesWaitingBehind(location, GitRepository.SpeedUpWrite) == 0 && clock.Elapsed < TimeSpan.FromSeconds(30))
                await Task.Delay(10);
            Assert.Equal(1, core.WritesWaitingBehind(location, GitRepository.SpeedUpWrite));
            Assert.Equal(0, core.WritesWaitingBehind(location, "another write"));
            Assert.False(commit.IsCompleted);

            release.SetResult(true);
            await applying.WaitAsync(TimeSpan.FromMinutes(2));
            await commit.WaitAsync(TimeSpan.FromMinutes(2));
            Assert.Equal(0, core.WritesWaitingBehind(location, GitRepository.SpeedUpWrite));
            Assert.Equal("Change a", Sandbox.Run(repo, "log", "-1", "--format=%s").Trim());
        }
        finally
        {
            release.TrySetResult(false);
            StopDaemon(repo);
        }
    }

    [Fact]
    public async Task Stopping_a_file_monitor_that_does_not_run_is_quiet()
    {
        using var sandbox = new Sandbox();
        var repo = InitWithCommit(sandbox);
        var core = await TestEnvironment.CoreAsync();
        await core.StopFileMonitorAsync(repo);
        await core.StopFileMonitorAsync(sandbox.Path("missing"));
        Assert.False(DaemonRunning(repo));
    }

    // ------------------------------------------------------------------ helpers

    private static string InitWithCommit(Sandbox sandbox, string name = "repo")
    {
        var repo = sandbox.Init(name);
        sandbox.Write(repo, "a.txt", $"{name}\n");
        sandbox.Commit(repo, "Initial commit");
        return repo;
    }

    private static string? LocalValue(string directory, string key)
    {
        var (code, output, _) = TryRun(directory, "config", "--local", "--get", key);
        return code == 0 ? output.Trim() : null;
    }

    private static IReadOnlyList<string> Extensions(string checkout)
    {
        var index = Path.GetFullPath(Sandbox.Run(checkout, "rev-parse", "--path-format=absolute", "--git-path", "index").Trim());
        return GitIndexFile.Read(index)?.Extensions ?? throw new InvalidOperationException($"{index} could not be read");
    }

    /// <summary>A status with optional locks allowed: Git starts the worktree's daemon (core.fsmonitor=true).</summary>
    private static void StartDaemon(string checkout)
    {
        var (code, _, error) = TryRun(checkout, ["status", "--porcelain"], optionalLocks: true);
        Assert.True(code == 0, error);
    }

    private static bool DaemonRunning(string checkout) =>
        DaemonPlatform && Directory.Exists(checkout) && TryRun(checkout, "fsmonitor--daemon", "status").Code == 0;

    private static void StopDaemon(string checkout)
    {
        if (DaemonPlatform && Directory.Exists(checkout))
            TryRun(checkout, "fsmonitor--daemon", "stop");
    }

    private static IEnumerable<int> Occurrences(string text, string value)
    {
        for (var index = text.IndexOf(value, StringComparison.OrdinalIgnoreCase); index >= 0;
             index = text.IndexOf(value, index + value.Length, StringComparison.OrdinalIgnoreCase))
            yield return index;
    }

    private static (int Code, string Output, string Error) TryRun(string directory, params string[] args) =>
        TryRun(directory, args, optionalLocks: false);

    private static (int Code, string Output, string Error) TryRun(string directory, string[] args, bool optionalLocks)
    {
        var info = new ProcessStartInfo(TestEnvironment.Git)
        {
            WorkingDirectory = directory, UseShellExecute = false, CreateNoWindow = true,
            RedirectStandardOutput = true, RedirectStandardError = true, StandardOutputEncoding = new UTF8Encoding(false)
        };
        info.Environment["LC_ALL"] = "C";
        if (!optionalLocks)
            info.Environment["GIT_OPTIONAL_LOCKS"] = "0";
        foreach (var arg in args)
            info.ArgumentList.Add(arg);
        using var process = Process.Start(info)!;
        var output = process.StandardOutput.ReadToEndAsync();
        var error = process.StandardError.ReadToEndAsync();
        process.WaitForExit();
        return (process.ExitCode, output.Result, error.Result);
    }
}
