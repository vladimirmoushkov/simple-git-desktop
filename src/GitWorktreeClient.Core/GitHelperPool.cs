using System.Diagnostics;

namespace GitWorktreeClient.Core;

/// <summary>
/// Long-lived Git helpers per repository and kind: at most <see cref="MaxPerKind"/> processes each,
/// one request at a time per process, closed after <see cref="IdleLifetime"/> without use, when the
/// repository is released (before every write through this library and on close), and when the files
/// Git reads once per process change (configuration, alternates, grafts, shallow, replace refs,
/// packed refs). A helper that fails is discarded and replaced once; if the replacement fails too the
/// caller is told to use a new process instead, and helpers of that kind are not retried for a minute.
/// </summary>
internal sealed class GitHelperPool : IDisposable
{
    public const int MaxPerKind = 2;
    public static readonly TimeSpan IdleLifetime = TimeSpan.FromSeconds(30);
    private static readonly TimeSpan RetryAfterFailure = TimeSpan.FromMinutes(1);
    private readonly GitProcess _git;
    private readonly Func<IReadOnlyList<string>> _sharedConfigFiles;
    private readonly Dictionary<(Type Kind, string Directory), Slot> _slots = [];
    private readonly Timer _sweeper;
    private bool _disposed;

    private sealed class Slot(string common)
    {
        public readonly string Common = common;
        public readonly SemaphoreSlim Capacity = new(MaxPerKind, MaxPerKind);
        public readonly List<GitHelper> Idle = [];
        public int Running;
        public long FailedAt;
    }

    public GitHelperPool(GitProcess git, Func<IReadOnlyList<string>> sharedConfigFiles)
    {
        _git = git;
        _sharedConfigFiles = sharedConfigFiles;
        _sweeper = new Timer(static state => ((GitHelperPool)state!).Sweep(), this, IdleLifetime, IdleLifetime);
    }

    /// <summary>Helpers started so far (tests and the benchmark).</summary>
    public int Started { get; private set; }

    /// <summary>True when an idle helper of this kind is running for the repository (no start cost).</summary>
    public bool IsWarm<THelper>(RepositoryLocation location) where THelper : GitHelper
    {
        lock (_slots)
            return _slots.TryGetValue((typeof(THelper), Key(location)), out var slot) && slot.Idle.Any(helper => helper.IsUsable);
    }

    /// <summary>
    /// Runs <paramref name="use"/> on a helper, starting one if needed. Returns false when no helper could
    /// answer (the caller then uses a new Git process); cancellation is propagated.
    /// </summary>
    public async Task<(bool Answered, T Result)> TryUseAsync<THelper, T>(RepositoryLocation location,
        Func<THelper, CancellationToken, Task<T>> use, CancellationToken token) where THelper : GitHelper
    {
        var key = (typeof(THelper), Key(location));
        Slot slot;
        lock (_slots)
        {
            if (_disposed)
                return (false, default!);
            if (!_slots.TryGetValue(key, out slot!))
                _slots[key] = slot = new Slot(Common(location));
            if (slot.FailedAt != 0 && Stopwatch.GetElapsedTime(slot.FailedAt) < RetryAfterFailure)
                return (false, default!);
        }

        await slot.Capacity.WaitAsync(token).ConfigureAwait(false);
        try
        {
            var stamp = Stamp(location);
            for (var attempt = 0; attempt < 2; attempt++)
            {
                var helper = Take(slot, stamp) ?? Start<THelper>(location, stamp);
                if (helper == null)
                    break;
                try
                {
                    var result = await use((THelper)helper, token).ConfigureAwait(false);
                    Return(slot, helper);
                    return (true, result);
                }
                catch (HelperUnavailableException)
                {
                    Discard(slot, helper);
                }
                catch
                {
                    Discard(slot, helper);
                    throw;
                }
            }
            lock (_slots)
                slot.FailedAt = Stopwatch.GetTimestamp();
            return (false, default!);
        }
        finally
        {
            slot.Capacity.Release();
        }
    }

    private GitHelper? Take(Slot slot, string stamp)
    {
        List<GitHelper> stale = [];
        GitHelper? found = null;
        lock (_slots)
        {
            for (var index = slot.Idle.Count - 1; index >= 0; index--)
            {
                var helper = slot.Idle[index];
                slot.Idle.RemoveAt(index);
                if (found == null && helper.IsUsable && helper.Stamp == stamp)
                    found = helper;
                else
                {
                    stale.Add(helper);
                    slot.Running--;
                }
            }
        }
        foreach (var helper in stale)
            helper.Dispose();
        return found;
    }

    private GitHelper? Start<THelper>(RepositoryLocation location, string stamp) where THelper : GitHelper
    {
        var args = typeof(THelper) == typeof(CatFileHelper) ? CatFileHelper.Arguments : DiffTreeHelper.Arguments;
        try
        {
            // Run inside the Git directory: object reads need no checkout, and on Windows a process whose
            // working directory is inside a linked worktree would keep that folder from being moved or removed.
            var process = _git.StartHelper(location.GitDirectory, args);
            GitHelper helper = typeof(THelper) == typeof(CatFileHelper)
                ? new CatFileHelper(process, args, stamp)
                : new DiffTreeHelper(process, args, stamp);
            lock (_slots)
            {
                Started++;
                var slot = _slots[(typeof(THelper), Key(location))];
                slot.Running++;
            }
            return helper;
        }
        catch (GitException)
        {
            return null;
        }
    }

    private void Return(Slot slot, GitHelper helper)
    {
        lock (_slots)
        {
            if (!_disposed && helper.IsUsable)
            {
                slot.Idle.Add(helper);
                return;
            }
            slot.Running--;
        }
        helper.Dispose();
    }

    private void Discard(Slot slot, GitHelper helper)
    {
        lock (_slots)
            slot.Running--;
        helper.Dispose();
    }

    /// <summary>Stops the helpers of every checkout of one repository (before writes, when the UI closes it).</summary>
    public void Release(RepositoryLocation location)
    {
        var common = Common(location);
        List<GitHelper> closing = [];
        lock (_slots)
        {
            foreach (var slot in _slots.Values)
            {
                if (!slot.Common.Equals(common, PathText.Default))
                    continue;
                closing.AddRange(slot.Idle);
                slot.Running -= slot.Idle.Count;
                slot.Idle.Clear();
                slot.FailedAt = 0;
            }
        }
        foreach (var helper in closing)
            helper.Dispose();
    }

    private void Sweep()
    {
        List<GitHelper> closing = [];
        lock (_slots)
        {
            foreach (var slot in _slots.Values)
            {
                foreach (var helper in slot.Idle.Where(helper => !helper.IsUsable || Stopwatch.GetElapsedTime(helper.LastUse) >= IdleLifetime).ToArray())
                {
                    slot.Idle.Remove(helper);
                    slot.Running--;
                    closing.Add(helper);
                }
            }
        }
        foreach (var helper in closing)
            helper.Dispose();
    }

    private static string Key(RepositoryLocation location) =>
        Path.TrimEndingDirectorySeparator(Path.GetFullPath(location.GitDirectory));

    private static string Common(RepositoryLocation location) =>
        Path.TrimEndingDirectorySeparator(Path.GetFullPath(location.CommonDirectory));

    /// <summary>Files Git reads once per process; a change retires the helper.</summary>
    private string Stamp(RepositoryLocation location)
    {
        var files = new List<string>
        {
            Path.Combine(location.CommonDirectory, "config"),
            Path.Combine(location.GitDirectory, "config.worktree"),
            Path.Combine(location.CommonDirectory, "objects", "info", "alternates"),
            Path.Combine(location.CommonDirectory, "info", "grafts"),
            Path.Combine(location.CommonDirectory, "shallow"),
            Path.Combine(location.CommonDirectory, "packed-refs"),
            Path.Combine(location.CommonDirectory, "refs", "replace")
        };
        files.AddRange(_sharedConfigFiles());
        return FileStamps.Combine(files);
    }

    public void Dispose()
    {
        List<GitHelper> closing;
        lock (_slots)
        {
            if (_disposed)
                return;
            _disposed = true;
            closing = _slots.Values.SelectMany(slot => slot.Idle).ToList();
            foreach (var slot in _slots.Values)
                slot.Idle.Clear();
        }
        _sweeper.Dispose();
        foreach (var helper in closing)
            helper.Dispose();
    }
}
