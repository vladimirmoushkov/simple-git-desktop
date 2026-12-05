using System.Diagnostics;
using LibGit2Sharp;

namespace GitWorktreeClient.Core;

/// <summary>
/// Reused LibGit2Sharp handles. libgit2 objects are not thread-safe, so a handle is leased to one reader
/// at a time (at most <see cref="MaxIdlePerDirectory"/> idle handles per directory; a concurrent reader
/// opens another). A handle is reused only while the files whose contents libgit2 caches for the life of a
/// handle are unchanged (configuration at every level, alternates, grafts, shallow, the pack directory, and
/// libgit2's search paths); otherwise it is reopened. libgit2 reloads the index, loose and packed refs and
/// HEAD on each use, and finds new objects by refreshing the object database on a miss. Idle handles are
/// closed after <see cref="IdleLifetime"/> so pack files are not held open (Windows cannot delete open files).
/// </summary>
internal sealed class NativeRepositoryPool : IDisposable
{
    public const int MaxIdlePerDirectory = 2;
    public static readonly TimeSpan IdleLifetime = TimeSpan.FromSeconds(30);
    private readonly Dictionary<string, List<Handle>> _idle = new(StringComparer.Ordinal);
    private readonly Func<IReadOnlyList<string>> _sharedConfigFiles;
    private readonly Timer _sweeper;
    private bool _disposed;

    public NativeRepositoryPool(Func<IReadOnlyList<string>> sharedConfigFiles)
    {
        _sharedConfigFiles = sharedConfigFiles;
        _sweeper = new Timer(static state => ((NativeRepositoryPool)state!).Sweep(), this, IdleLifetime, IdleLifetime);
    }

    /// <summary>Number of handles opened (for tests and the benchmark).</summary>
    public int Opened { get; private set; }

    internal sealed class Handle(Repository repository, string stamp, string common)
    {
        public Repository Repository { get; } = repository;
        public string Common { get; } = common;
        public string Stamp { get; } = stamp;
        public long LastUse { get; set; } = Stopwatch.GetTimestamp();
    }

    public readonly struct Lease : IDisposable
    {
        private readonly NativeRepositoryPool? _pool;
        private readonly string _key;
        private readonly Handle _handle;

        internal Lease(NativeRepositoryPool pool, string key, Handle handle)
        {
            _pool = pool;
            _key = key;
            _handle = handle;
        }

        public Repository Repository => _handle.Repository;

        public void Dispose() => _pool?.Return(_key, _handle);
    }

    /// <summary>Leases a handle for <paramref name="directory"/> (the path libgit2 opens: a checkout or a Git directory).</summary>
    public Lease Open(string directory, RepositoryLocation location)
    {
        var key = Path.TrimEndingDirectorySeparator(Path.GetFullPath(directory));
        var stamp = Stamp(location);
        List<Handle>? stale = null;
        Handle? reused = null;
        lock (_idle)
        {
            ObjectDisposedException.ThrowIf(_disposed, this);
            if (_idle.TryGetValue(key, out var handles))
            {
                for (var index = handles.Count - 1; index >= 0; index--)
                {
                    var handle = handles[index];
                    handles.RemoveAt(index);
                    if (reused == null && handle.Stamp == stamp)
                        reused = handle;
                    else
                        (stale ??= []).Add(handle);
                }
            }
        }
        if (stale != null)
            foreach (var handle in stale)
                handle.Repository.Dispose();
        if (reused != null)
            return new Lease(this, key, reused);

        var repository = new Repository(key);
        // libgit2 (LibGit2Sharp 0.32) does not load the repository's own configuration when opened on a linked
        // worktree: only system and global levels are present. Reads that depend on configuration must not use
        // such a handle; commit and reference reads open the common directory instead.
        if (!PathText.Same(location.CommonDirectory, location.GitDirectory, PathText.Default) &&
            !repository.Config.Any(entry => entry.Level == ConfigurationLevel.Local))
        {
            repository.Dispose();
            throw new NotSupportedException("libgit2 does not read this linked worktree's repository configuration.");
        }
        lock (_idle)
            Opened++;
        return new Lease(this, key, new Handle(repository, stamp, CommonKey(location)));
    }

    private void Return(string key, Handle handle)
    {
        handle.LastUse = Stopwatch.GetTimestamp();
        lock (_idle)
        {
            if (!_disposed)
            {
                if (!_idle.TryGetValue(key, out var handles))
                    _idle[key] = handles = [];
                if (handles.Count < MaxIdlePerDirectory)
                {
                    handles.Add(handle);
                    return;
                }
            }
        }
        handle.Repository.Dispose();
    }

    /// <summary>Closes the idle handles of every checkout of one repository (before a write, or on close).</summary>
    public void Release(RepositoryLocation location)
    {
        var common = CommonKey(location);
        List<Handle> closing = [];
        lock (_idle)
        {
            foreach (var (key, handles) in _idle.ToArray())
            {
                closing.AddRange(handles.Where(handle => handle.Common.Equals(common, PathText.Default)));
                handles.RemoveAll(handle => handle.Common.Equals(common, PathText.Default));
                if (handles.Count == 0)
                    _idle.Remove(key);
            }
        }
        foreach (var handle in closing)
            handle.Repository.Dispose();
    }

    private static string CommonKey(RepositoryLocation location) =>
        Path.TrimEndingDirectorySeparator(Path.GetFullPath(location.CommonDirectory));

    private void Sweep()
    {
        List<Handle> closing = [];
        lock (_idle)
        {
            foreach (var (key, handles) in _idle.ToArray())
            {
                closing.AddRange(handles.Where(handle => Stopwatch.GetElapsedTime(handle.LastUse) >= IdleLifetime));
                handles.RemoveAll(handle => Stopwatch.GetElapsedTime(handle.LastUse) >= IdleLifetime);
                if (handles.Count == 0)
                    _idle.Remove(key);
            }
        }
        foreach (var handle in closing)
            handle.Repository.Dispose();
    }

    /// <summary>Sizes and write times of everything libgit2 reads once per handle.</summary>
    private string Stamp(RepositoryLocation location)
    {
        var files = new List<string>
        {
            Path.Combine(location.CommonDirectory, "config"),
            Path.Combine(location.GitDirectory, "config.worktree"),
            Path.Combine(location.CommonDirectory, "objects", "info", "alternates"),
            Path.Combine(location.CommonDirectory, "info", "grafts"),
            Path.Combine(location.CommonDirectory, "shallow"),
            Path.Combine(location.CommonDirectory, "commondir"),
            Path.Combine(location.GitDirectory, "commondir"),
            Path.Combine(location.CommonDirectory, "objects", "pack")
        };
        files.AddRange(_sharedConfigFiles());
        return LibGit2Search.Generation + "|" + FileStamps.Combine(files);
    }

    public void Dispose()
    {
        List<Handle> closing;
        lock (_idle)
        {
            if (_disposed)
                return;
            _disposed = true;
            closing = _idle.Values.SelectMany(handles => handles).ToList();
            _idle.Clear();
        }
        _sweeper.Dispose();
        foreach (var handle in closing)
            handle.Repository.Dispose();
    }
}

/// <summary>Cheap change detection from file system metadata (no content is read).</summary>
internal static class FileStamps
{
    /// <summary>One line per path: length and last write time, or "-" when missing.</summary>
    public static string Combine(IEnumerable<string> paths)
    {
        var text = new System.Text.StringBuilder();
        foreach (var path in paths)
            text.Append(Of(path)).Append('|');
        return text.ToString();
    }

    public static string Of(string path)
    {
        try
        {
            var info = new FileInfo(path);
            if (info.Exists)
                return $"{info.Length}:{info.LastWriteTimeUtc.Ticks}";
            var directory = new DirectoryInfo(path);
            return directory.Exists ? $"d:{directory.LastWriteTimeUtc.Ticks}" : "-";
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or ArgumentException)
        {
            return "?";
        }
    }
}

/// <summary>Path comparison that follows the file system: the repository's core.ignorecase, else the platform default.</summary>
internal static class PathText
{
    /// <summary>Windows and macOS file systems are case-insensitive by default; Linux file systems are not.</summary>
    public static StringComparison Default { get; } =
        OperatingSystem.IsWindows() || OperatingSystem.IsMacOS() ? StringComparison.OrdinalIgnoreCase : StringComparison.Ordinal;

    public static StringComparer DefaultComparer { get; } =
        Default == StringComparison.OrdinalIgnoreCase ? StringComparer.OrdinalIgnoreCase : StringComparer.Ordinal;

    public static StringComparison For(Repository repository) =>
        repository.Config.Get<bool>("core.ignorecase")?.Value is { } ignoreCase
            ? ignoreCase ? StringComparison.OrdinalIgnoreCase : StringComparison.Ordinal
            : Default;

    public static bool Same(string left, string right, StringComparison comparison) =>
        string.Equals(Path.TrimEndingDirectorySeparator(Path.GetFullPath(left)),
            Path.TrimEndingDirectorySeparator(Path.GetFullPath(right)), comparison);
}
