using System.Text.RegularExpressions;

namespace SimpleGit.Core;

/// <summary>
/// Git's speed-ups for large working trees, as one checkout's local configuration has them: the built-in file monitor
/// (<c>core.fsmonitor=true</c>, a daemon per worktree; Windows and macOS, Git 2.37 or later, not on a network drive) and
/// the untracked cache (<c>core.untrackedCache=true</c>).
/// </summary>
/// <param name="FileMonitorSupported">Git's file monitor can run for this working tree.</param>
/// <param name="FileMonitorUnavailable">Why it cannot (null when it can).</param>
/// <param name="FileMonitorOn"><c>core.fsmonitor</c> is true in the local configuration.</param>
/// <param name="CustomFileMonitor"><c>core.fsmonitor</c> names a hook (for example Watchman): left as it is.</param>
/// <param name="UntrackedCacheOn"><c>core.untrackedCache</c> is true in the local configuration.</param>
public sealed record GitSpeedUpState(bool FileMonitorSupported, string? FileMonitorUnavailable, bool FileMonitorOn,
    bool CustomFileMonitor, bool UntrackedCacheOn)
{
    /// <summary>Everything the speed-up controls is on: the untracked cache, and a file monitor where one can run.</summary>
    public bool IsOn => UntrackedCacheOn && (FileMonitorOn || CustomFileMonitor || !FileMonitorSupported);
}

/// <summary>What <see cref="GitRepository.ApplySpeedUpAsync"/> turned on.</summary>
/// <param name="FileMonitor">The file monitor is on (set now, already set, or a hook the user configured).</param>
/// <param name="UntrackedCache">The untracked cache is on.</param>
/// <param name="Submodules">Initialized submodules that got the same settings.</param>
public sealed record GitSpeedUpResult(bool FileMonitor, bool UntrackedCache, int Submodules);

/// <summary>
/// Where Git's file monitor can run and how the untracked cache is checked. Tests replace it to simulate another
/// platform, an older Git or a network drive.
/// </summary>
internal sealed class SpeedUpPlatform
{
    public static SpeedUpPlatform Default { get; } = new();

    /// <summary>The OS has Git's built-in file monitor daemon (Windows and macOS; Linux has none).</summary>
    public bool HasFileMonitorDaemon { get; init; } = OperatingSystem.IsWindows() || OperatingSystem.IsMacOS();

    /// <summary>Replaces the version and build features the selected Git reports (tests).</summary>
    public (Version Version, bool HasDaemon)? Git { get; init; }

    /// <summary>The path is on a network drive or share (Git refuses its file monitor there).</summary>
    public Func<string, bool> IsNetworkPath { get; init; } = NetworkPaths.IsNetwork;

    /// <summary>
    /// Replaces <c>git update-index --test-untracked-cache</c> (tests). The real test takes about 14 s (it waits between
    /// mtime probes), so it runs only where directory times are in doubt: a working tree on a network drive.
    /// </summary>
    public Func<string, CancellationToken, Task<bool>>? UntrackedCacheTest { get; init; }
}

/// <summary>Network drives and shares: UNC paths, mapped network drives, and network mounts on macOS and Linux.</summary>
internal static class NetworkPaths
{
    public static bool IsNetwork(string path)
    {
        try
        {
            var full = Path.GetFullPath(path);
            if (OperatingSystem.IsWindows())
            {
                if (full.StartsWith(@"\\", StringComparison.Ordinal) || full.StartsWith("//", StringComparison.Ordinal))
                    return !full.StartsWith(@"\\?\", StringComparison.Ordinal) || full.StartsWith(@"\\?\UNC\", StringComparison.OrdinalIgnoreCase);
                return Path.GetPathRoot(full) is { Length: > 0 } root && new DriveInfo(root).DriveType == DriveType.Network;
            }
            // The mount that holds the path: the longest mount point it starts with.
            var mount = DriveInfo.GetDrives()
                .Where(drive => full.StartsWith(drive.RootDirectory.FullName, StringComparison.Ordinal))
                .MaxBy(drive => drive.RootDirectory.FullName.Length);
            return mount?.DriveType == DriveType.Network;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException or NotSupportedException)
        {
            return false;
        }
    }
}

public sealed partial class GitRepository
{
    /// <summary>The holder name of speed-up writes (<see cref="WritesWaitingBehind"/>).</summary>
    public const string SpeedUpWrite = "speed-up";

    /// <summary>The first Git with the built-in file monitor daemon (Windows and macOS).</summary>
    public static readonly Version FileMonitorMinimumVersion = new(2, 37);

    private Task<(Version Version, bool HasDaemon)>? _gitBuild;

    /// <summary>Platform checks for the speed-ups (internal: tests simulate another platform or Git).</summary>
    internal SpeedUpPlatform SpeedUp { get; set; } = SpeedUpPlatform.Default;

    /// <summary>
    /// Reads whether the speed-ups can run for <paramref name="checkout"/> and whether its local configuration has them
    /// on. A read: nothing is written and no test runs in the working tree.
    /// </summary>
    public async Task<GitSpeedUpState> ReadSpeedUpAsync(RepositoryLocation checkout, CancellationToken token = default)
    {
        var worktree = await RequireTopLevelAsync(checkout, token).ConfigureAwait(false);
        var unavailable = await FileMonitorUnavailableAsync(worktree, token).ConfigureAwait(false);
        var values = await ReadSpeedUpValuesAsync(worktree, token).ConfigureAwait(false);
        return new GitSpeedUpState(unavailable == null, unavailable, values.FileMonitor == true, values.CustomFileMonitor,
            values.UntrackedCache == true);
    }

    /// <summary>
    /// Turns the speed-ups on for <paramref name="checkout"/>: <c>git config --local core.untrackedCache true</c> and, where
    /// Git's file monitor can run, <c>git config --local core.fsmonitor true</c>, in the repository and in each initialized
    /// submodule's own configuration. A file monitor hook the user configured is kept. Then one status with optional locks
    /// allowed writes the caches into the index (and starts the file monitor). The global and system configuration are
    /// never touched. Runs under the repository's write lock.
    /// </summary>
    public async Task<GitSpeedUpResult> ApplySpeedUpAsync(RepositoryLocation checkout, CancellationToken token = default)
    {
        GitSpeedUpResult? applied = null;
        await InWriteLockAsync(checkout, async () =>
        {
            var worktree = await RequireTopLevelAsync(checkout, token).ConfigureAwait(false);
            var fileMonitor = await FileMonitorUnavailableAsync(worktree, token).ConfigureAwait(false) == null;
            var untrackedCache = !SpeedUp.IsNetworkPath(worktree) || await TestUntrackedCacheAsync(worktree, token).ConfigureAwait(false);
            var submodules = await PopulatedSubmodulesAsync(worktree, token).ConfigureAwait(false);
            var monitorOn = false;
            foreach (var directory in submodules.Prepend(worktree))
            {
                var values = await ReadSpeedUpValuesAsync(directory, token).ConfigureAwait(false);
                if (fileMonitor && !values.CustomFileMonitor && values.FileMonitor != true)
                    await SetLocalAsync(directory, "core.fsmonitor", "true").ConfigureAwait(false);
                if (untrackedCache && values.UntrackedCache != true)
                    await SetLocalAsync(directory, "core.untrackedCache", "true").ConfigureAwait(false);
                if (directory == worktree)
                    monitorOn = values.CustomFileMonitor || fileMonitor;
            }
            await WarmUpStatusAsync(checkout, worktree, submodules).ConfigureAwait(false);
            applied = new GitSpeedUpResult(monitorOn, untrackedCache, submodules.Count);
        }, token, holder: SpeedUpWrite).ConfigureAwait(false);
        return applied!;
    }

    /// <summary>
    /// Turns the speed-ups off for <paramref name="checkout"/>: unsets <c>core.fsmonitor</c> (unless it names a hook) and
    /// <c>core.untrackedCache</c> in the repository and its initialized submodules, drops the caches from their indexes
    /// (<c>git update-index --no-untracked-cache --no-fsmonitor</c>; Git's default keeps an untracked cache that is already
    /// there), and stops the file monitor daemons of the repository's worktrees and those submodules.
    /// </summary>
    public Task RemoveSpeedUpAsync(RepositoryLocation checkout, CancellationToken token = default) =>
        InWriteLockAsync(checkout, async () =>
        {
            var worktree = await RequireTopLevelAsync(checkout, token).ConfigureAwait(false);
            var submodules = await PopulatedSubmodulesAsync(worktree, token).ConfigureAwait(false);
            foreach (var directory in submodules.Prepend(worktree))
            {
                var values = await ReadSpeedUpValuesAsync(directory, token).ConfigureAwait(false);
                var changed = false;
                if (values.FileMonitor == true)
                    changed |= await UnsetLocalAsync(directory, "core.fsmonitor").ConfigureAwait(false);
                if (values.UntrackedCache == true)
                    changed |= await UnsetLocalAsync(directory, "core.untrackedCache").ConfigureAwait(false);
                if (changed)
                {
                    IReadOnlyList<string> args = values.CustomFileMonitor
                        ? ["update-index", "--no-untracked-cache"]
                        : ["update-index", "--no-untracked-cache", "--no-fsmonitor"];
                    await RunMutationAsync(directory, args, literal: false, interactive: false).ConfigureAwait(false);
                }
            }
            if (!SpeedUp.HasFileMonitorDaemon)
                return;
            var worktrees = await ListWorktreesAsync(checkout, CancellationToken.None).ConfigureAwait(false);
            var directories = worktrees.Where(tree => !tree.IsBare && !tree.IsPrunable).Select(tree => tree.Path)
                .Where(path => !string.Equals(Path.GetFullPath(path), worktree, PathComparison))
                .Prepend(worktree).Concat(submodules);
            foreach (var directory in directories)
                await StopFileMonitorAsync(directory).ConfigureAwait(false);
        }, token, holder: SpeedUpWrite);

    /// <summary>
    /// Stops the file monitor daemon of the worktree at <paramref name="worktree"/>, if one runs ("not running" is
    /// ignored). Before a worktree is deleted or moved: on Windows a daemon may hold its folder.
    /// </summary>
    internal async Task StopFileMonitorAsync(string worktree)
    {
        if (!SpeedUp.HasFileMonitorDaemon || !Directory.Exists(worktree))
            return;
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(15));
        try
        {
            await _git.RunAsync(worktree, ["fsmonitor--daemon", "stop"], limit.Token).ConfigureAwait(false);
        }
        catch (Exception ex) when (ex is OperationCanceledException or GitException) { }
    }

    /// <summary>The working tree's top folder, or a <see cref="GitException"/>: a bare repository, or a path Git does not see as a checkout's top.</summary>
    private async Task<string> RequireTopLevelAsync(RepositoryLocation checkout, CancellationToken token)
    {
        var worktree = checkout.WorktreePath ?? throw new GitException("A bare repository has no working files to speed up.", -1);
        if (!Directory.Exists(worktree))
            throw new GitException($"The folder {worktree} does not exist.", -1);
        var result = await _git.RunAsync(worktree, ["rev-parse", "--is-inside-work-tree", "--show-prefix"], token).ConfigureAwait(false);
        if (result.ExitCode != 0 || Lines(result.Output) is not ["true"])
            throw new GitException($"{worktree} is not the top folder of a Git checkout.", result.ExitCode == 0 ? -1 : result.ExitCode);
        return Path.TrimEndingDirectorySeparator(Path.GetFullPath(worktree));
    }

    /// <summary>Why Git's file monitor cannot run for <paramref name="worktree"/>, or null.</summary>
    private async Task<string?> FileMonitorUnavailableAsync(string worktree, CancellationToken token)
    {
        if (!SpeedUp.HasFileMonitorDaemon)
            return "Git's file monitor runs on Windows and macOS.";
        var (version, daemon) = await GitBuildAsync(token).ConfigureAwait(false);
        if (version < FileMonitorMinimumVersion)
            return $"Git's file monitor needs Git {FileMonitorMinimumVersion} or later (this is {version}).";
        if (!daemon)
            return "This Git was built without its file monitor.";
        if (SpeedUp.IsNetworkPath(worktree))
            return "Git's file monitor does not run on a network drive.";
        return null;
    }

    private Task<(Version Version, bool HasDaemon)> GitBuildAsync(CancellationToken token)
    {
        if (SpeedUp.Git is { } simulated)
            return Task.FromResult(simulated);
        var read = _gitBuild;
        if (read is { IsFaulted: false, IsCanceled: false })
            return read.WaitAsync(token);
        read = _gitBuild = ReadGitBuildAsync();
        return read.WaitAsync(token);
    }

    private async Task<(Version Version, bool HasDaemon)> ReadGitBuildAsync()
    {
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(30));
        var result = await _git.RunAsync(Environment.CurrentDirectory, ["version", "--build-options"], limit.Token).ConfigureAwait(false);
        result.EnsureSuccess();
        return ParseGitBuild(result.Output);
    }

    /// <summary>"git version 2.46.2.windows.1" (or "2.39.5 (Apple Git-154)") and the "feature: fsmonitor--daemon" line.</summary>
    internal static (Version Version, bool HasDaemon) ParseGitBuild(string output)
    {
        var match = GitVersionLine().Match(output);
        var version = match.Success
            ? new Version(int.Parse(match.Groups[1].Value), int.Parse(match.Groups[2].Value),
                match.Groups[3].Success ? int.Parse(match.Groups[3].Value) : 0)
            : new Version(0, 0);
        var daemon = Lines(output).Any(line => line.Trim() == "feature: fsmonitor--daemon");
        return (version, daemon);
    }

    [GeneratedRegex(@"git version (\d+)\.(\d+)(?:\.(\d+))?")]
    private static partial Regex GitVersionLine();

    /// <summary>Runs Git's own check that the file system updates directory times as the untracked cache needs.</summary>
    private async Task<bool> TestUntrackedCacheAsync(string worktree, CancellationToken token)
    {
        if (SpeedUp.UntrackedCacheTest is { } simulated)
            return await simulated(worktree, token).ConfigureAwait(false);
        var result = await _git.RunAsync(worktree, ["update-index", "--test-untracked-cache"], token, readOnly: false)
            .ConfigureAwait(false);
        return result.ExitCode == 0;
    }

    private readonly record struct SpeedUpValues(bool? FileMonitor, bool CustomFileMonitor, bool? UntrackedCache);

    /// <summary>The local values of <c>core.fsmonitor</c> and <c>core.untrackedCache</c> (null when unset).</summary>
    private async Task<SpeedUpValues> ReadSpeedUpValuesAsync(string directory, CancellationToken token)
    {
        var result = await _git.RunAsync(directory,
            ["config", "--local", "--null", "--get-regexp", @"^core\.(fsmonitor|untrackedcache)$"], token).ConfigureAwait(false);
        result.EnsureSuccess(1);
        bool? monitor = null, untracked = null;
        var custom = false;
        foreach (var field in result.Output.Split('\0', StringSplitOptions.RemoveEmptyEntries))
        {
            var pair = field.Split('\n', 2);
            var value = pair.Length == 2 ? pair[1] : "true";
            switch (pair[0])
            {
                case "core.fsmonitor":
                    // A value that is not a boolean is the path of a hook (Watchman and the like).
                    monitor = ParseBoolean(value);
                    custom = monitor == null && value.Trim().Length > 0;
                    break;
                case "core.untrackedcache":
                    untracked = ParseBoolean(value);
                    break;
            }
        }
        return new SpeedUpValues(custom ? null : monitor, custom, untracked);
    }

    /// <summary>Git's boolean spellings; null for anything else (a hook path, "keep").</summary>
    private static bool? ParseBoolean(string value) => value.Trim().ToLowerInvariant() switch
    {
        "true" or "yes" or "on" or "1" => true,
        "false" or "no" or "off" or "0" or "" => false,
        var text when long.TryParse(text, out var number) => number != 0,
        _ => null
    };

    private Task SetLocalAsync(string directory, string key, string value) =>
        RunMutationAsync(directory, ["config", "--local", key, value], literal: false, interactive: false);

    /// <summary>Unsets a local key; false when it was not set (Git exits 5).</summary>
    private async Task<bool> UnsetLocalAsync(string directory, string key)
    {
        var result = await _git.RunAsync(directory, ["config", "--local", "--unset-all", key], CancellationToken.None, readOnly: false)
            .ConfigureAwait(false);
        result.EnsureSuccess(5);
        return result.ExitCode == 0;
    }

    /// <summary>
    /// Writes the caches the app's own reads use into the indexes. The refresh never writes the index (no optional locks),
    /// and Git keeps an untracked cache only for the untracked mode it was built with, so this runs exactly the refresh's
    /// commands, with optional locks allowed: the checkout status (<see cref="StatusArguments"/>, recursive or not as the
    /// refresh chooses) in the superproject, then the per-submodule read (<see cref="SubmoduleStatusArguments"/>) in each
    /// initialized submodule, each to the end. The superproject's recursion is not relied on: Git passes <c>-c</c>
    /// options on to the submodules and would store the wrong mode there. Not cancelled; the output is not used.
    /// </summary>
    private async Task WarmUpStatusAsync(RepositoryLocation checkout, string worktree, IReadOnlyList<string> submodules)
    {
        await WarmUpAsync(worktree, StatusArguments(submoduleContent: !CanLeaveSubmoduleContent(checkout))).ConfigureAwait(false);
        foreach (var submodule in submodules)
            await WarmUpAsync(submodule, SubmoduleStatusArguments).ConfigureAwait(false);
    }

    private async Task WarmUpAsync(string directory, IReadOnlyList<string> args)
    {
        try
        {
            var result = await _git.RunAsync(directory, args, CancellationToken.None, readOnly: false).ConfigureAwait(false);
            result.EnsureSuccess();
        }
        catch (GitException ex) when (ex.ExitCode == 0)
        {
            // More output than a view would show: the status itself succeeded.
        }
    }

    /// <summary>
    /// The initialized submodules under <paramref name="worktree"/> (from <c>.gitmodules</c>, nested ones included): those
    /// whose folder Git sees as the top of their own checkout. An uninitialized submodule's folder belongs to the
    /// superproject, so nothing is ever written there.
    /// </summary>
    private async Task<IReadOnlyList<string>> PopulatedSubmodulesAsync(string worktree, CancellationToken token, int depth = 0)
    {
        if (depth > 8 || !File.Exists(Path.Combine(worktree, ".gitmodules")))
            return [];
        var listed = await _git.RunAsync(worktree,
            ["config", "--file", ".gitmodules", "--null", "--get-regexp", @"^submodule\..*\.path$"], token).ConfigureAwait(false);
        if (listed.ExitCode != 0)
            return [];
        var found = new List<string>();
        foreach (var field in listed.Output.Split('\0', StringSplitOptions.RemoveEmptyEntries))
        {
            if (field.Split('\n', 2) is not [_, var relative] || relative.Trim().Length == 0)
                continue;
            string path;
            try { path = Path.TrimEndingDirectorySeparator(Path.GetFullPath(Path.Combine(worktree, relative))); }
            catch (Exception ex) when (ex is ArgumentException or NotSupportedException or PathTooLongException) { continue; }
            if (!path.StartsWith(worktree + Path.DirectorySeparatorChar, PathComparison) ||
                !(File.Exists(Path.Combine(path, ".git")) || Directory.Exists(Path.Combine(path, ".git"))))
                continue;
            var top = await _git.RunAsync(path, ["rev-parse", "--is-inside-work-tree", "--show-prefix"], token).ConfigureAwait(false);
            if (top.ExitCode != 0 || Lines(top.Output) is not ["true"])
                continue;
            found.Add(path);
            found.AddRange(await PopulatedSubmodulesAsync(path, token, depth + 1).ConfigureAwait(false));
        }
        return found;
    }
}
